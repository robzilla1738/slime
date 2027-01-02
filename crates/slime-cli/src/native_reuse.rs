//! One verified local result per native library. The compiler and target
//! toolchain are part of the key. No MIR or environment values go to disk.
mod units;
pub(crate) use units::Units;
mod wasm;
pub(crate) use wasm::WasmBackend;

use crate::commands::BuildRequest;
use crate::native_output::{generated_header, verified_files, BuildOutput};
use slime_llvm::{emit::EmissionCost, CodegenOptions, ResolvedCpu, TargetCpu};
use slime_lsp::json::{obj, parse_json, JsonValue as Json};
use slime_mir::Module;
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Key(blake3::Hasher);

impl Hasher for Key {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn finish(&self) -> u64 {
        let mut prefix = [0; 8];
        prefix.copy_from_slice(&self.0.finalize().as_bytes()[..8]);
        u64::from_le_bytes(prefix)
    }
}

const BYPASS_ENV_VARS: &[&str] = &[
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
    "OBJCPLUS_INCLUDE_PATH",
    "CLANG_CONFIG_FILE_SYSTEM_DIR",
    "CLANG_CONFIG_FILE_USER_DIR",
    "CLANG_NO_DEFAULT_CONFIG",
    "CCC_OVERRIDE_OPTIONS",
    "COMPILER_PATH",
    "GCC_EXEC_PREFIX",
    "LIBRARY_PATH",
    "LD_PRELOAD",
    "DYLD_INSERT_LIBRARIES",
];

/// Explicit environment allowlist of variables that can alter compiler/linker
/// output without changing command-line flags or resolved toolchain binaries.
/// Loader search paths (`LD_LIBRARY_PATH`, `DYLD_*`, `LD_RUN_PATH`, `TOOLCHAINS`)
/// are hashed here rather than bypassed so caching stays active on hosts where
/// they are permanently set (e.g., containers/conda/Nix) while any change
/// invalidates the key. `SOURCE_DATE_EPOCH`, `ZERO_AR_DATE`, `LC_ALL`, and `TZ`
/// are overridden by `sanitize_env_for_repro()`. `PATH` is omitted because
/// resolved tool binaries are hashed directly.
const SEMANTIC_ENV_VARS: &[&str] = &[
    "SDKROOT",
    "DEVELOPER_DIR",
    "MACOSX_DEPLOYMENT_TARGET",
    "IPHONEOS_DEPLOYMENT_TARGET",
    "TVOS_DEPLOYMENT_TARGET",
    "WATCHOS_DEPLOYMENT_TARGET",
    "DRIVERKIT_DEPLOYMENT_TARGET",
    "XROS_DEPLOYMENT_TARGET",
    "LD_LIBRARY_PATH",
    "LD_RUN_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "TOOLCHAINS",
    "SLIME_TOOLCHAIN_ID",
];

impl Key {
    fn compiler(domain: &str) -> io::Result<Self> {
        Self::compiler_with_env(domain, |name| env::var_os(name))
    }

    fn compiler_with_env(
        domain: &str,
        mut get_env: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> io::Result<Self> {
        // Include paths and external driver config/override inputs can alter
        // compilation outside the installed toolchain binary.
        for name in BYPASS_ENV_VARS {
            if get_env(name).is_some_and(|value| !value.is_empty()) {
                return Err(io::ErrorKind::Unsupported.into());
            }
        }
        let mut key = Key::default();
        domain.hash(&mut key);
        key.file(&env::current_exe()?)?;
        let mut sdk_root = None;
        for name in SEMANTIC_ENV_VARS {
            name.hash(&mut key);
            match get_env(name) {
                Some(value) if !value.is_empty() => {
                    1u8.hash(&mut key);
                    value.hash(&mut key);
                    if *name == "SDKROOT" {
                        sdk_root = Some(PathBuf::from(value));
                    }
                }
                _ => 0u8.hash(&mut key),
            }
        }
        if let Some(sdk) = sdk_root {
            for meta in ["SDKSettings.plist", "SDKSettings.json"] {
                let candidate = sdk.join(meta);
                if candidate.is_file() {
                    key.file(&candidate)?;
                }
            }
        }
        key.tool("clang")?;
        Ok(key)
    }

    fn native(triple: &str) -> io::Result<Self> {
        // Apple dispatcher resolution can take almost as long as hashing
        // Slime itself. Both inputs are independent and both must succeed
        // before consulting the record, still under the output writer lock.
        let archiver = || -> io::Result<_> {
            let mut key = Key::default();
            key.tool(crate::native_output::archiver(triple))?;
            Ok(key.0.finalize())
        };
        let compiler = || Key::compiler("slime-native-v3");
        let (mut key, ar) = if cfg!(target_os = "macos") {
            std::thread::scope(|scope| -> io::Result<_> {
                let worker = std::thread::Builder::new().spawn_scoped(scope, archiver)?;
                let key = compiler();
                let ar = worker
                    .join()
                    .map_err(|_| io::Error::other("archiver check failed"))?;
                Ok((key?, ar?))
            })?
        } else {
            (compiler()?, archiver()?)
        };
        key.write(ar.as_bytes());
        Ok(key)
    }

    fn file(&mut self, path: &Path) -> io::Result<()> {
        let mut hash = blake3::Hasher::new();
        hash.update_reader(File::open(path)?)?;
        self.write(hash.finalize().as_bytes());
        Ok(())
    }

    fn tool(&mut self, name: &str) -> io::Result<()> {
        // The compiler companion is one versioned installation. Its inventory
        // fingerprints the dynamic libraries, resource headers and linker too.
        let path = if Path::new(name).is_absolute() {
            PathBuf::from(name)
        } else {
            let cmd = slime_llvm::compiler::command(name).map_err(io::Error::other)?;
            let program = Path::new(cmd.get_program());
            if program.is_absolute() {
                let root = program.parent().and_then(Path::parent).ok_or(io::ErrorKind::InvalidInput)?;
                self.file(&root.join("slime-clang-v1"))?;
                program.to_owned()
            } else {
                let dirs = env::var_os("PATH").ok_or(io::ErrorKind::NotFound)?;
                let file_name = if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
                    format!("{name}.exe")
                } else {
                    name.to_owned()
                };
                env::split_paths(&dirs)
                    .map(|dir| dir.join(&file_name))
                    .find(|path| path.is_file())
                    .ok_or(io::ErrorKind::NotFound)?
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if path.metadata()?.permissions().mode() & 0o111 == 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        let path = path.canonicalize()?;
        path.hash(self);
        self.file(&path)?;
        // Apple ships dispatcher executables in /usr/bin. The selected
        // developer directory can change without changing those bytes.
        #[cfg(target_os = "macos")]
        if path.parent() == Some(Path::new("/usr/bin")) {
            let result = std::process::Command::new("/usr/bin/xcrun")
                .args(["--find", name])
                .output()?;
            if !result.status.success() {
                return Err(io::ErrorKind::NotFound.into());
            }
            let real = String::from_utf8(result.stdout).map_err(io::Error::other)?;
            let real = Path::new(real.trim_end()).canonicalize()?;
            real.hash(self);
            self.file(&real)?;
        }
        Ok(())
    }

    fn module(&mut self, mir: &Module) {
        // Exhaustive so adding a MIR field requires a cache decision. Use
        // ConstValue's bitwise Hash for signed zero and NaN payloads.
        macro_rules! fields {
            ($($field:ident),*) => {
                let Module { $($field,)* specializations, lanes_metadata, budget_frame_ms, comptime_origins: _, comptime_stats: _ } = mir;
                $($field.hash(self);)*
                lanes_metadata.len().hash(self);
                for (fid, lm) in lanes_metadata {
                    (fid, lm.width_bits, lm.lanes, &lm.elem_bits).hash(self);
                }
                budget_frame_ms.map(f32::to_bits).hash(self);
                specializations.len().hash(self);
                for (name, cost) in specializations {
                    // Wall-clock lowering measurements are not code inputs.
                    (name, &cost.template, &cost.arguments, &cost.callbacks).hash(self);
                }
            }
        }
        fields!(
            name,
            target,
            declared_targets,
            carried_type_transfer,
            contains_secrets,
            embedded_assets,
            structs,
            linear_structs,
            view_structs,
            view_enums,
            owned_structs,
            linear_enums,
            unpacked_linear_temps,
            narrow_fields,
            narrow_field_shapes,
            narrow_buffer_shapes,
            adapted_slice_elements,
            assertion_messages,
            enums,
            table_types,
            tables,
            buffer_copy_tables,
            func_sigs,
            globals,
            functions,
            test_step_limits,
            forall_tests,
            provider_tests,
            release_tests,
            test_roots,
            entry_points,
            world_type,
            budget_binary_kb,
            shared_structs,
            once_lock_structs,
            cpu_gpu_fns,
            fork_gpu_kernels,
            fat_ptr_structs,
            vtables,
            copy_env_vtables,
            extern_fns,
            user_drops
        );
    }
}

pub(crate) struct Slot {
    key: blake3::Hash,
    mir: blake3::Hash,
    ir: Option<blake3::Hash>,
    path: PathBuf,
    receipt: PathBuf,
}

pub(crate) struct Hit {
    pub receipt: String,
    pub cpu: ResolvedCpu,
    pub emission: BTreeMap<String, EmissionCost>,
    pub paths: Vec<String>,
}

impl Slot {
    pub fn new(
        output: &BuildOutput,
        req: &BuildRequest<'_>,
        opts: &CodegenOptions,
        mir: &Module,
        artifacts: &[String],
        adapters: &str,
        stem: &str,
    ) -> io::Result<Self> {
        if req.debug || opts.target_cpu == TargetCpu::Native {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let mut key = Key::native(&opts.native_triple)?;
        // Include each option even when it currently has no effect. The
        // encoding is local to this exact compiler executable.
        format!("{:?} {opts:?}", req.target).hash(&mut key);
        (
            req.file,
            req.lib,
            req.release,
            req.record,
            req.fault_inject,
            req.emit_llvm,
            req.emit_iface,
            req.emit_shaders,
            req.emit_glsl_es,
            req.spirv_y_up,
            req.spirv_combined_samplers,
            adapters,
        )
            .hash(&mut key);
        for artifact in artifacts {
            let path = Path::new(artifact);
            path.strip_prefix(output.path()).map_err(io::Error::other)?.hash(&mut key);
            key.file(path)?;
        }
        // Both lookup paths bind the build inputs above. The second may
        // differ only in MIR and must match the complete final LLVM text.
        let common = key.0.finalize();
        key.module(mir);
        Ok(Self {
            key: common,
            mir: key.0.finalize(),
            ir: None,
            path: output
                .root()
                .join(".slime-native")
                .join(format!("{stem}.reuse")),
            receipt: output.root().join(format!("{stem}.slime-native.json")),
        })
    }

    fn seal(&self, receipt: &[u8], payload: &[u8]) -> blake3::Hash {
        let mut hash = blake3::Hasher::new_keyed(self.key.as_bytes());
        hash.update(&(receipt.len() as u64).to_le_bytes())
            .update(receipt)
            .update(payload);
        hash.finalize()
    }

    pub fn bind_ir(&mut self, ir: &str) {
        self.ir = Some(blake3::keyed_hash(self.key.as_bytes(), ir.as_bytes()));
    }

    pub fn lookup(&self, root: &Path, stem: &str) -> Option<Hit> {
        if !self.path.symlink_metadata().ok()?.is_file()
            || !self.receipt.symlink_metadata().ok()?.is_file()
        {
            return None;
        }
        let body = fs::read_to_string(&self.receipt).ok()?;
        let record = fs::read(&self.path).ok()?;
        let (seal, payload) = record.split_at_checked(32)?;
        if seal != self.seal(body.as_bytes(), payload).as_bytes() {
            return None;
        }
        // Authenticate both fingerprints together so damage to one
        // cannot turn a rejected exact lookup into a backend hit.
        let (mir, rest) = payload.split_at_checked(32)?;
        let (ir, payload) = rest.split_at_checked(32)?;
        let matches = match self.ir {
            Some(expected) => ir == expected.as_bytes(),
            None => mir == self.mir.as_bytes(),
        };
        if !matches {
            return None;
        }
        let names = verified_files(root, root, stem, &body).ok()?;
        let header = format!("{stem}.h");
        if !names.contains(&header) && generated_header(&root.join(header)).ok()? {
            return None;
        }
        let mut paths: Vec<_> = names
            .iter()
            .map(|name| root.join(name).display().to_string())
            .collect();
        paths.push(self.receipt.display().to_string());
        let meta = parse_json(std::str::from_utf8(payload).ok()?).ok()?;
        let cpu = ResolvedCpu {
            requested: meta.get("requested")?.as_str()?.to_owned(),
            cpu: meta.get("cpu")?.as_str()?.to_owned(),
            features: meta
                .get("features")?
                .as_array()?
                .iter()
                .map(|f| Some(f.as_str()?.to_owned()))
                .collect::<Option<_>>()?,
        };
        let Json::Object(costs) = meta.get("ir_bytes")? else {
            return None;
        };
        let mut emission = BTreeMap::new();
        for (name, bytes) in costs {
            emission.insert(
                name.clone(),
                EmissionCost {
                    ir_bytes: bytes.as_usize()?,
                    elapsed: Default::default(),
                },
            );
        }
        Some(Hit {
            receipt: body,
            cpu,
            emission,
            paths,
        })
    }

    pub fn save(
        &self,
        stage: &Path,
        receipt: &[u8],
        cpu: &ResolvedCpu,
        emission: &BTreeMap<String, EmissionCost>,
    ) -> io::Result<()> {
        let meta = obj([
            ("requested", Json::String(cpu.requested.clone())),
            ("cpu", Json::String(cpu.cpu.clone())),
            (
                "features",
                Json::Array(cpu.features.iter().cloned().map(Json::String).collect()),
            ),
            (
                "ir_bytes",
                Json::Object(
                    emission
                        .iter()
                        .map(|(k, v)| (k.clone(), Json::Number(v.ir_bytes as f64)))
                        .collect(),
                ),
            ),
        ])
        .to_json_string();
        let ir = self
            .ir
            .ok_or_else(|| io::Error::other("missing native IR fingerprint"))?;
        let payload = [
            self.mir.as_bytes().as_slice(),
            ir.as_bytes(),
            meta.as_bytes(),
        ]
        .concat();
        let seal = self.seal(receipt, &payload);
        let tmp = stage.join("reuse");
        fs::write(&tmp, [seal.as_bytes().as_slice(), &payload].concat())?;
        fs::rename(tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn key_for(pairs: &[(&str, &str)]) -> io::Result<blake3::Hash> {
        let map: BTreeMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        Key::compiler_with_env("slime-native-v3", |name| map.get(name).cloned())
            .map(|k| k.0.finalize())
    }

    #[test]
    fn compiler_key_ignores_unrelated_env_vars_and_hashes_semantic_ones() {
        let a = key_for(&[("UNRELATED_A", "alpha"), ("TZ", "America/New_York"), ("HOME", "/a")])
            .expect("key a");
        let b = key_for(&[("UNRELATED_B", "beta"), ("TZ", "Asia/Tokyo"), ("HOME", "/b")])
            .expect("key b");
        assert_eq!(a, b);

        for name in SEMANTIC_ENV_VARS {
            let val = if *name == "SDKROOT" { "/nonexistent/sdk-a" } else { "14.0" };
            let other = if *name == "SDKROOT" { "/nonexistent/sdk-b" } else { "15.0" };
            let k1 = key_for(&[(name, val)]).expect(name);
            let k2 = key_for(&[(name, other)]).expect(name);
            assert_ne!(a, k1, "{name} must affect compiler key");
            assert_ne!(k1, k2, "{name} values must produce distinct keys");
        }
    }

    #[test]
    fn compiler_key_bypasses_on_override_env_vars() {
        for name in BYPASS_ENV_VARS {
            let err = key_for(&[(name, "/override")]).expect_err("must bypass");
            assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{name}");
        }
    }
}
