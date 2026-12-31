//! Shared scripting, locked single-file dependencies, effects reporting,
//! checked interactive REPL session, and snapshot notebook engine (`Y08`).

pub(crate) mod notebook;
pub(crate) mod session;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::time::Instant;

use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::SourceMap;
use slime_llvm::{CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_mir::{Module as MirModule, Type as MirType};
use slime_pkg::{
    compile_package_with_sources, parse_toml, sha256_hex, verify_lockfile_for_target,
    CompilePkgOptions, Edition, Lockfile, Manifest, TargetKind, TomlValue,
};
use slime_vm::{Value, Vm, VmError};

use crate::cap_providers::{HostCapabilities, IoMode, RunIoConfig};
use crate::commands::{
    build_native_harness, build_result_main_harness, format_mir_value_for_main, format_value,
    inject_native_runtime_init, json_escape, module_stem, next_arg, rename_llvm_main,
    render_diags, render_mapped_diags, value_to_json,
};

/// Result of parsing leading `#!` shebang and optional `//! ```slime.toml` header.
#[derive(Clone, Debug)]
pub(crate) struct ScriptSource {
    /// Full source with a leading `#!` shebang commented out (exact offsets/lines preserved).
    pub source: String,
    /// Optional embedded TOML manifest from a leading `//! ```slime.toml ... //! ``` ` block.
    pub manifest_toml: Option<String>,
}

/// Prepared script ready for check, execution, locking, or standalone native build.
pub(crate) struct PreparedScript {
    pub path: PathBuf,
    pub stem: String,
    pub mir: MirModule,
    pub sources: SourceMap,
    pub lockfile: Option<Lockfile>,
    pub lock_path: PathBuf,
    pub native_links: Vec<String>,
    #[cfg(any(unix, windows))]
    pub _loaded_libs: Vec<(String, std::sync::Arc<slime_cranelift::trampoline::DynamicLib>)>,
    #[cfg(not(any(unix, windows)))]
    pub _loaded_libs: Vec<()>,
    pub effects: ScriptEffects,
    pub staging_dir: Option<PathBuf>,
}

impl Drop for PreparedScript {
    fn drop(&mut self) {
        if let Some(dir) = self.staging_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Declared and transitive capability effects plus required runtime grants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScriptEffects {
    pub direct_caps: BTreeSet<String>,
    pub dependency_caps: BTreeSet<String>,
    pub required_grants: Vec<String>,
}

impl ScriptEffects {
    pub fn to_json(&self) -> String {
        let arr = |items: &BTreeSet<String>| {
            let inner: Vec<String> = items.iter().map(|s| format!("\"{}\"", json_escape(s))).collect();
            format!("[{}]", inner.join(","))
        };
        let grants: Vec<String> = self
            .required_grants
            .iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect();
        format!(
            "{{\"direct_caps\":{},\"dependency_caps\":{},\"required_grants\":[{}]}}",
            arr(&self.direct_caps),
            arr(&self.dependency_caps),
            grants.join(",")
        )
    }
}

/// Replaces a leading `#!...` line with `//...` so byte offsets and line numbers match the file.
pub(crate) fn strip_shebang(raw: &str) -> String {
    if !raw.starts_with("#!") {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    out.push_str("//");
    out.push_str(&raw[2..]);
    out
}

/// Extracts an optional `//! ```slime.toml ... //! ``` ` manifest block from module doc comments.
pub(crate) fn parse_script_source(raw: &str) -> Result<ScriptSource, String> {
    let source = strip_shebang(raw);
    let mut in_fence = false;
    let mut manifest_lines = Vec::new();
    let mut saw_manifest = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("//!") {
            let body = after.strip_prefix(' ').unwrap_or(after);
            if !in_fence {
                if matches!(body.trim(), "```slime.toml" | "```toml") {
                    if saw_manifest {
                        return Err("script may declare at most one `//! ```slime.toml` manifest block".into());
                    }
                    in_fence = true;
                    saw_manifest = true;
                }
            } else if body.trim() == "```" {
                in_fence = false;
            } else {
                manifest_lines.push(body.to_owned());
            }
        } else if in_fence {
            return Err("unclosed `//! ```slime.toml` manifest block in script header".into());
        } else if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        } else {
            break;
        }
    }
    if in_fence {
        return Err("unclosed `//! ```slime.toml` manifest block in script header".into());
    }
    let manifest_toml = saw_manifest.then(|| {
        let mut s = manifest_lines.join("\n");
        if !s.ends_with('\n') {
            s.push('\n');
        }
        s
    });
    Ok(ScriptSource {
        source,
        manifest_toml,
    })
}

/// Computes the companion lockfile path for a single-file script (`foo.slime` -> `foo.slime.lock`).
pub(crate) fn script_lock_path(script_path: &Path) -> PathBuf {
    let mut name = script_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "script.slime".into());
    name.push(".lock");
    script_path.with_file_name(name)
}

fn rewrite_relative_paths(table: &mut std::collections::BTreeMap<String, TomlValue>, base_dir: &Path) {
    for val in table.values_mut() {
        if let TomlValue::Table(dep_tbl) = val {
            if let Some(TomlValue::Str(raw_path)) = dep_tbl.get("path") {
                let p = Path::new(raw_path);
                if p.is_relative() {
                    let abs = base_dir.join(p);
                    let resolved = abs.canonicalize().unwrap_or(abs);
                    dep_tbl.insert(
                        "path".to_owned(),
                        TomlValue::Str(resolved.to_string_lossy().replace('\\', "/")),
                    );
                }
            }
        }
    }
}

fn format_toml_value(val: &TomlValue) -> String {
    match val {
        TomlValue::Str(s) => format!(
            "\"{}\"",
            s.replace('\\', "\\\\").replace('"', "\\\"")
        ),
        TomlValue::Int(n) => n.to_string(),
        TomlValue::Bool(b) => b.to_string(),
        TomlValue::Array(items) => {
            let parts: Vec<String> = items.iter().map(format_toml_value).collect();
            format!("[{}]", parts.join(", "))
        }
        TomlValue::Table(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k} = {}", format_toml_value(v)))
                .collect();
            format!("{{ {} }}", parts.join(", "))
        }
    }
}

fn serialize_toml_root(root: &std::collections::BTreeMap<String, TomlValue>) -> String {
    let mut out = String::new();
    for (section, val) in root {
        match val {
            TomlValue::Table(map) => {
                if section == "target" {
                    for (tname, tval) in map {
                        if let TomlValue::Table(tmap) = tval {
                            for (sub, sval) in tmap {
                                if let TomlValue::Table(smap) = sval {
                                    out.push_str(&format!("[target.{tname}.{sub}]\n"));
                                    for (k, v) in smap {
                                        out.push_str(&format!("{k} = {}\n", format_toml_value(v)));
                                    }
                                    out.push('\n');
                                }
                            }
                        }
                    }
                } else {
                    out.push_str(&format!("[{section}]\n"));
                    for (k, v) in map {
                        out.push_str(&format!("{k} = {}\n", format_toml_value(v)));
                    }
                    out.push('\n');
                }
            }
            TomlValue::Array(items) if !items.is_empty() && items.iter().all(|v| matches!(v, TomlValue::Table(_))) => {
                for item in items {
                    if let TomlValue::Table(map) = item {
                        out.push_str(&format!("[[{section}]]\n"));
                        for (k, v) in map {
                            out.push_str(&format!("{k} = {}\n", format_toml_value(v)));
                        }
                        out.push('\n');
                    }
                }
            }
            other => {
                out.push_str(&format!("{section} = {}\n", format_toml_value(other)));
            }
        }
    }
    out
}

fn materialize_script_manifest(
    manifest_toml: &str,
    stem: &str,
    script_dir: &Path,
) -> Result<(String, String, String), String> {
    let mut root = parse_toml(manifest_toml)?;
    if !root.contains_key("package") {
        let mut pkg = std::collections::BTreeMap::new();
        pkg.insert("name".to_owned(), TomlValue::Str(stem.to_owned()));
        pkg.insert("version".to_owned(), TomlValue::Str("0.1.0".to_owned()));
        pkg.insert("edition".to_owned(), TomlValue::Str("0.5".to_owned()));
        root.insert("package".to_owned(), TomlValue::Table(pkg));
    }
    let entry_rel = "main.slime".to_owned();
    let mut bin_tbl = std::collections::BTreeMap::new();
    bin_tbl.insert("name".to_owned(), TomlValue::Str(stem.to_owned()));
    bin_tbl.insert("path".to_owned(), TomlValue::Str(entry_rel.clone()));
    root.insert("bin".to_owned(), TomlValue::Array(vec![TomlValue::Table(bin_tbl)]));
    // Hash the un-rewritten manifest (relative dep paths) for portable root lockfile identity.
    let portable_toml = serialize_toml_root(&root);
    if let Some(TomlValue::Table(deps)) = root.get_mut("dependencies") {
        rewrite_relative_paths(deps, script_dir);
    }
    if let Some(TomlValue::Table(targets)) = root.get_mut("target") {
        for tval in targets.values_mut() {
            if let TomlValue::Table(tmap) = tval {
                if let Some(TomlValue::Table(deps)) = tmap.get_mut("dependencies") {
                    rewrite_relative_paths(deps, script_dir);
                }
            }
        }
    }
    Ok((serialize_toml_root(&root), portable_toml, entry_rel))
}

fn unique_stage_dir(stem: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "slime_script_stage_{stem}_{}_{nanos}",
        std::process::id()
    ))
}

/// Normalizes absolute local `path:` sources inside `<script>.lock` to portable relative
/// paths or content-addressed `sha256:` identities, and replaces the staged root script's
/// hash with `portable_root_sha` computed over relative (un-rewritten) manifest paths.
pub(crate) fn portable_lockfile(
    lock: &Lockfile,
    script_dir: &Path,
    root_name: &str,
    portable_root_sha: &str,
) -> Lockfile {
    let mut out = lock.clone();
    let canonical_base = script_dir
        .canonicalize()
        .unwrap_or_else(|_| script_dir.to_path_buf());
    for pkg in &mut out.packages {
        if pkg.name == root_name {
            pkg.sha256 = portable_root_sha.to_owned();
            pkg.source = format!("sha256:{portable_root_sha}");
            continue;
        }
        if let Some(raw) = pkg.source.strip_prefix("path:") {
            let p = Path::new(raw);
            if p.is_absolute() {
                if let Ok(rel) = p.strip_prefix(&canonical_base) {
                    pkg.source = format!("path:{}", rel.to_string_lossy().replace('\\', "/"));
                } else {
                    pkg.source = format!("sha256:{}", pkg.sha256);
                }
            }
        }
    }
    out
}

/// Extracts direct, dependency, and grant effects for a compiled script module.
pub(crate) fn extract_script_effects(
    mir: &MirModule,
    lockfile: Option<&Lockfile>,
) -> ScriptEffects {
    let mut direct_caps = BTreeSet::new();
    if let Some(entry) = mir.func_by_name("main") {
        let (live, _) = slime_mir::tree_shake(mir, &[entry.id]);
        for f in &live.functions {
            for cap in &f.needs.caps {
                direct_caps.insert(cap.clone());
            }
        }
    } else {
        for f in &mir.functions {
            for cap in &f.needs.caps {
                direct_caps.insert(cap.clone());
            }
        }
    }
    let mut dependency_caps = BTreeSet::new();
    if let Some(lock) = lockfile {
        for pkg in &lock.packages {
            for cap in &pkg.capabilities {
                dependency_caps.insert(cap.clone());
            }
        }
    }
    let mut all_caps = direct_caps.clone();
    all_caps.extend(dependency_caps.iter().cloned());
    let mut required_grants = Vec::new();
    if all_caps.contains("Fs") {
        required_grants.push("--grant-fs <DIR> [--grant-fs-ro]".to_owned());
    }
    if all_caps.contains("Net") || all_caps.contains("Tls") {
        required_grants.push("--grant-net <SPEC>".to_owned());
    }
    if all_caps.contains("Db") {
        required_grants.push("--grant-db <PATH|:memory:>".to_owned());
    }
    ScriptEffects {
        direct_caps,
        dependency_caps,
        required_grants,
    }
}

/// Parses, checks, resolves local locked dependencies, and lowers a single-file script.
pub(crate) fn prepare_script(
    file: &str,
    locked: bool,
    offline: bool,
    target: TargetKind,
    profile: BuildProfile,
    json: bool,
) -> Result<PreparedScript, String> {
    let path = PathBuf::from(file);
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read script `{file}`: {e}"))?;
    let parsed = parse_script_source(&raw)?;
    let stem = module_stem(file);
    let script_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let lock_path = script_lock_path(&path);

    if let Some(manifest_toml) = parsed.manifest_toml {
        let (rewritten_toml, portable_toml, entry_rel) =
            materialize_script_manifest(&manifest_toml, &stem, &script_dir)?;
        let stage = unique_stage_dir(&stem);
        fs::create_dir_all(&stage)
            .map_err(|e| format!("failed to stage script workspace: {e}"))?;
        let stage_res = (|| -> Result<PreparedScript, String> {
            fs::write(stage.join("slime.toml"), rewritten_toml)
                .map_err(|e| format!("failed to write staged slime.toml: {e}"))?;
            fs::write(stage.join(&entry_rel), &parsed.source)
                .map_err(|e| format!("failed to write staged script entry: {e}"))?;
            let mut sources = SourceMap::new();
            let pkg = compile_package_with_sources(
                &stage,
                &CompilePkgOptions {
                    target,
                    profile,
                    locked: false,
                    offline,
                    ..Default::default()
                },
                &mut sources,
            )
            .map_err(|diags| render_mapped_diags(&sources, &diags, json))?;
            if !pkg.graph.warnings.is_empty() && !json {
                eprint!("{}", render_mapped_diags(&sources, &pkg.graph.warnings, false));
            }
            let portable_root_sha = slime_pkg::hash_package_sources(
                &stage,
                Some(portable_toml.as_bytes()),
                |p| {
                    fs::read(p)
                        .map(std::borrow::Cow::Owned)
                        .map_err(|e| format!("failed to read `{}`: {e}", p.display()))
                },
            )?;
            let normalized_lock = portable_lockfile(
                &pkg.lockfile,
                &script_dir,
                &pkg.graph.root_name,
                &portable_root_sha,
            );
            if locked {
                let expected = Lockfile::load(&lock_path).map_err(|e| {
                    format!(
                        "missing or unreadable script lockfile `{}` (run `slime script lock {file}`): {e}",
                        lock_path.display()
                    )
                })?;
                verify_lockfile_for_target(&normalized_lock, &expected, target)
                    .map_err(|errs| format!("script lockfile mismatch:\n{}", errs.join("\n")))?;
            }
            let native_links = if target == TargetKind::Native {
                crate::ffi_links::collect_trusted_links(&pkg.graph)?
            } else {
                Vec::new()
            };
            #[cfg(any(unix, windows))]
            let libs = crate::ffi_links::preload_trusted_links_with_paths(&pkg.graph)?;
            #[cfg(not(any(unix, windows)))]
            let libs = crate::ffi_links::preload_trusted_links(&pkg.graph)?;
            let effects = extract_script_effects(&pkg.mir, Some(&normalized_lock));
            Ok(PreparedScript {
                path,
                stem,
                mir: pkg.mir,
                sources,
                lockfile: Some(normalized_lock),
                lock_path,
                native_links,
                _loaded_libs: libs,
                effects,
                staging_dir: Some(stage.clone()),
            })
        })();
        if stage_res.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        return stage_res;
    }

    let edition = Manifest::source_edition(&path).unwrap_or(Edition::V05);
    let mut mir = compile_to_mir_for_target_with_edition(
        &stem,
        &parsed.source,
        profile,
        target.pointer_width(),
        edition,
    )
    .map_err(|diags| render_diags(file, &parsed.source, &diags, json))?;
    verify_mir(&mut mir).map_err(|diags| render_diags(file, &parsed.source, &diags, json))?;
    let mut sources = SourceMap::new();
    sources.add_file(file, parsed.source);
    slime_hir::register_std_sources(&mut sources);
    let effects = extract_script_effects(&mir, None);
    Ok(PreparedScript {
        path,
        stem,
        mir,
        sources,
        lockfile: None,
        lock_path,
        native_links: Vec::new(),
        _loaded_libs: Vec::new(),
        effects,
        staging_dir: None,
    })
}

/// Shared runtime grant flag parser reused by `repl`, `script`, and `notebook`.
pub(crate) fn try_parse_grant_flag(
    args: &[String],
    i: &mut usize,
    cfg: &mut RunIoConfig,
) -> Result<bool, String> {
    match args[*i].as_str() {
        "--io-mode" => {
            let m = next_arg(args, i, "--io-mode")?;
            cfg.mode = match m.as_str() {
                "os" => IoMode::Os,
                "memory" => IoMode::Memory,
                "recorded" => IoMode::Recorded,
                "failing" => IoMode::Failing,
                _ => return Err(format!("invalid `--io-mode` `{m}` (expected os|memory|recorded|failing)")),
            };
            Ok(true)
        }
        "--grant-fs" => {
            let root = next_arg(args, i, "--grant-fs")?;
            cfg.fs_root = Some((PathBuf::from(root), false));
            Ok(true)
        }
        "--grant-fs-ro" => {
            let Some((_, ro)) = cfg.fs_root.as_mut() else {
                return Err("--grant-fs-ro requires --grant-fs <dir>".to_owned());
            };
            *ro = true;
            Ok(true)
        }
        "--grant-net" => {
            cfg.net_grant.push(next_arg(args, i, "--grant-net")?);
            Ok(true)
        }
        "--grant-db" => {
            cfg.db_grant = Some(next_arg(args, i, "--grant-db")?);
            Ok(true)
        }
        "--record-io" => {
            cfg.record_io = Some(PathBuf::from(next_arg(args, i, "--record-io")?));
            Ok(true)
        }
        "--replay-io" => {
            cfg.replay_io = Some(PathBuf::from(next_arg(args, i, "--replay-io")?));
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Validates grant combinations identically across `repl`, `script`, and `notebook`.
pub(crate) fn validate_io_config(cfg: &RunIoConfig) -> Result<(), String> {
    if cfg.replay_io.is_some() && cfg.mode != IoMode::Recorded {
        return Err("--replay-io requires --io-mode recorded".into());
    }
    if matches!(cfg.mode, IoMode::Recorded | IoMode::Failing) && cfg.record_io.is_some() {
        return Err("--record-io requires --io-mode os or memory".into());
    }
    if cfg.mode != IoMode::Recorded && !cfg.net_grant.is_empty() {
        cfg.net_grant()?;
    }
    Ok(())
}

/// Renders active runtime grants as a JSON object for parity reporting.
pub(crate) fn grants_to_json(cfg: &RunIoConfig) -> String {
    let mode = match cfg.mode {
        IoMode::Os => "os",
        IoMode::Memory => "memory",
        IoMode::Recorded => "recorded",
        IoMode::Failing => "failing",
    };
    let fs_json = match &cfg.fs_root {
        Some((p, ro)) => format!(
            "{{\"root\":\"{}\",\"readonly\":{ro}}}",
            json_escape(&p.to_string_lossy())
        ),
        None => "null".to_owned(),
    };
    let net_items: Vec<String> = cfg
        .net_grant
        .iter()
        .map(|s| format!("\"{}\"", json_escape(s)))
        .collect();
    let db_json = match &cfg.db_grant {
        Some(db) => format!("\"{}\"", json_escape(db)),
        None => "null".to_owned(),
    };
    format!(
        "{{\"io_mode\":\"{mode}\",\"fs\":{fs_json},\"net\":[{}],\"db\":{db_json}}}",
        net_items.join(",")
    )
}

/// Execution backend for `slime script run`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScriptBackend {
    #[default]
    Vm,
    Jit,
    Native,
}

/// Summary returned by executing a script (or compiling and running it natively).
pub(crate) struct ScriptRunOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub result_json: String,
    pub elapsed_ms: f64,
}

fn prepare_native_binary(
    prepared: &PreparedScript,
    out_path: &Path,
    release: bool,
    opt_level: OptLevel,
) -> Result<(PathBuf, u64), String> {
    let mir = &prepared.mir;
    let main_fn = mir
        .func_by_name("main")
        .ok_or_else(|| format!("script `{}` must define `fn main()`", prepared.path.display()))?;
    if main_fn.param_count != 0 {
        return Err("script `main` must take 0 parameters (use `Process.arg(i)` for script arguments)".into());
    }
    let result_eid = slime_llvm::result_main::result_enum_id(mir, &main_fn.ret_ty);
    let result_ok_is_unit = result_eid
        .is_some_and(|eid| slime_llvm::result_main::result_ok_type(mir, eid) == MirType::Unit);
    let has_print = mir.functions.iter().any(|f| {
        f.blocks.iter().any(|b| {
            b.stmts
                .iter()
                .any(|s| matches!(s, slime_mir::Statement::Print { .. }))
        })
    });
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level,
        wasm_exports: vec!["main".to_owned()],
        result_main: result_eid.map(|_| !result_ok_is_unit),
        ..CodegenOptions::default()
    };
    let emitted = slime_llvm::emit::emit_module_with_trap_sources(
        mir,
        &opts,
        None,
        Some(&prepared.sources),
    )
    .map_err(|e| e.to_string())?;
    let ir_owned = rename_llvm_main(&emitted.llvm_ir);
    let binary_main = main_fn.ret_ty == MirType::I32
        || (main_fn.needs.contains("Stdio")
            && slime_llvm::driver::ir_referenced_symbols(&ir_owned)
                .contains("slime_cap_process_write_bytes"));
    let harness = if result_eid.is_some() {
        build_result_main_harness(false)
    } else if main_fn.ret_ty == MirType::I32 {
        build_native_harness("__slime_user_main", &[], &main_fn.ret_ty, &[], has_print, false, true)?
    } else if main_fn.ret_ty == MirType::Unit {
        build_native_harness("__slime_user_main", &[], &main_fn.ret_ty, &[], true, false, binary_main)?
    } else {
        build_native_harness("__slime_user_main", &[], &main_fn.ret_ty, &[], has_print, false, false)?
    };
    let harness = inject_native_runtime_init(harness, &ir_owned, false);
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
        }
    }
    let _ = slime_llvm::driver::compile_native_with_links(
        &ir_owned,
        out_path,
        &opts,
        Some(&harness),
        false,
        &prepared.native_links,
    )
    .map_err(|e| e.to_string())?;
    if release {
        slime_llvm::driver::strip_native_binary(out_path, &opts.native_triple)
            .map_err(|e| e.to_string())?;
    }
    let raw_bytes = fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    Ok((out_path.to_path_buf(), raw_bytes))
}

/// Compiles a single-file script (with its local locked dependencies) into a standalone executable.
pub(crate) fn compile_script_executable(
    prepared: &PreparedScript,
    out_path: &Path,
    release: bool,
    opt_size: bool,
) -> Result<(PathBuf, u64), String> {
    let opt = if !release {
        OptLevel::O0
    } else if opt_size {
        OptLevel::Oz
    } else {
        OptLevel::O3
    };
    prepare_native_binary(prepared, out_path, release, opt)
}

fn interpret_main_value(
    mir: &MirModule,
    ret_ty: &MirType,
    val: &Value,
    stdout: &mut String,
) -> (i32, String, String) {
    if let Some(eid) = slime_llvm::result_main::result_enum_id(mir, ret_ty) {
        if let Value::Enum { variant, payload, .. } = val {
            if *variant == 1 {
                let err_ty = slime_llvm::result_main::result_err_type(mir, eid);
                let msg = payload
                    .first()
                    .map(|pv| format_mir_value_for_main(mir, &err_ty, pv, 0))
                    .unwrap_or_else(|| "()".to_owned());
                return (1, format!("error: {msg}\n"), value_to_json(val));
            }
            let ok_ty = slime_llvm::result_main::result_ok_type(mir, eid);
            if ok_ty != MirType::Unit {
                if let Some(pv) = payload.first() {
                    stdout.push_str(&format_mir_value_for_main(mir, &ok_ty, pv, 0));
                    stdout.push('\n');
                }
            }
            return (0, String::new(), value_to_json(val));
        }
    }
    match (ret_ty, val) {
        (MirType::I32, Value::I32(code)) => (*code, String::new(), value_to_json(val)),
        (MirType::Unit, _) => (0, String::new(), "null".to_owned()),
        _ => {
            stdout.push_str(&format_value(val));
            stdout.push('\n');
            (0, String::new(), value_to_json(val))
        }
    }
}

/// Executes a prepared script while preserving return values, exit codes, stdout/stderr, and grants.
pub(crate) fn run_script(
    prepared: &PreparedScript,
    io_cfg: &RunIoConfig,
    backend: ScriptBackend,
    script_args: &[String],
) -> Result<ScriptRunOutcome, String> {
    let mir = &prepared.mir;
    let main_fn = mir
        .func_by_name("main")
        .ok_or_else(|| format!("script `{}` must define `fn main()`", prepared.path.display()))?;
    if main_fn.param_count != 0 {
        return Err("script `main` must take 0 parameters (use `Process.arg(i)` for script arguments)".into());
    }
    let ret_ty = main_fn.ret_ty.clone();
    let mut argv = Vec::with_capacity(script_args.len() + 1);
    argv.push(prepared.path.to_string_lossy().into_owned());
    argv.extend(script_args.iter().cloned());
    let mut run_cfg = io_cfg.clone();
    run_cfg.process_args = Some(argv);

    let start = Instant::now();
    let outcome = match backend {
        ScriptBackend::Vm => {
            let mut vm = Vm::new(mir);
            vm.config.max_steps = u64::MAX;
            #[cfg(any(unix, windows))]
            crate::ffi_links::register_mir_externs_for_vm(&mut vm, mir, &prepared._loaded_libs)?;
            let mut host_caps = HostCapabilities::from_config(&run_cfg)?;
            let res = vm.call_by_name_with_caps("main", Vec::new(), &mut host_caps, None);
            crate::child_scope::cancel_all_scopes(50);
            match res {
                Ok(v) => {
                    host_caps.flush_io_log(&run_cfg)?;
                    let mut stdout = vm.take_stdout();
                    let (exit_code, stderr, result_json) =
                        interpret_main_value(mir, &ret_ty, &v, &mut stdout);
                    ScriptRunOutcome {
                        exit_code,
                        stdout,
                        stderr,
                        result_json,
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
                Err(VmError::Trap { code, message, .. }) => {
                    let stdout = vm.take_stdout();
                    ScriptRunOutcome {
                        exit_code: 100 + (code as i32),
                        stdout,
                        stderr: format!("error: vm trap {code:?} ({}): {message}\n", code as u32),
                        result_json: "null".to_owned(),
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
                Err(e) => {
                    let stdout = vm.take_stdout();
                    ScriptRunOutcome {
                        exit_code: 1,
                        stdout,
                        stderr: format!("error: {e}\n"),
                        result_json: "null".to_owned(),
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
            }
        }
        ScriptBackend::Jit => {
            #[cfg(any(unix, windows))]
            let mut mir_jit = mir.clone();
            #[cfg(not(any(unix, windows)))]
            let mir_jit = mir.clone();
            #[cfg(any(unix, windows))]
            crate::ffi_links::assign_mir_extern_libs(&mut mir_jit, &prepared._loaded_libs);
            let mut host_caps = HostCapabilities::from_config(&run_cfg)?;
            let mut session = LiveSession::new(
                mir_jit,
                JitOptions {
                    verify_mode: VerifyMode::Full,
                    ..JitOptions::default()
                },
            )
            .map_err(|e| e.to_string())?;
            let res = session.call_by_name_with_caps("main", Vec::new(), &mut host_caps);
            crate::child_scope::cancel_all_scopes(50);
            match res {
                Ok(v) => {
                    host_caps.flush_io_log(&run_cfg)?;
                    let mut stdout = session.take_stdout();
                    let (exit_code, stderr, result_json) =
                        interpret_main_value(mir, &ret_ty, &v, &mut stdout);
                    ScriptRunOutcome {
                        exit_code,
                        stdout,
                        stderr,
                        result_json,
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
                Err(e) => {
                    let stdout = session.take_stdout();
                    ScriptRunOutcome {
                        exit_code: 1,
                        stdout,
                        stderr: format!("error: {e}\n"),
                        result_json: "null".to_owned(),
                        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                    }
                }
            }
        }
        ScriptBackend::Native => {
            if io_cfg.mode != IoMode::Os || io_cfg.record_io.is_some() || io_cfg.replay_io.is_some()
            {
                return Err(
                    "--backend native requires --io-mode os (use --backend vm or jit for memory/recorded/failing)"
                        .into(),
                );
            }
            static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp_bin = std::env::temp_dir().join(format!(
                "slime_script_run_{}_{}_{seq}_{nanos}{}",
                prepared.stem,
                std::process::id(),
                std::env::consts::EXE_SUFFIX
            ));
            let _ = prepare_native_binary(prepared, &tmp_bin, false, OptLevel::O2)?;
            let mut cmd = ProcessCommand::new(&tmp_bin);
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.arg0(&prepared.path);
            }
            #[cfg(windows)]
            {
                cmd.env("SLIME_SCRIPT_ARGV0", &prepared.path);
            }
            cmd.args(script_args);
            io_cfg.apply_native_env(&mut cmd);
            let output_res = cmd.output();
            let _ = fs::remove_file(&tmp_bin);
            let output = output_res.map_err(|e| format!("failed to run compiled script: {e}"))?;
            let exit_code = output.status.code().unwrap_or(1);
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let result_json = format!("{exit_code}");
            ScriptRunOutcome {
                exit_code,
                stdout,
                stderr,
                result_json,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            }
        }
    };
    Ok(outcome)
}

/// Computes a deterministic SHA-256 hex digest over arbitrary UTF-8 text.
pub(crate) fn digest_str(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_shebang_preserves_length_and_lines() {
        let raw = "#!/usr/bin/env -S slime script run\npub fn main() {}\n";
        let out = strip_shebang(raw);
        assert_eq!(out.len(), raw.len());
        assert_eq!(out.lines().count(), raw.lines().count());
        assert!(out.starts_with("///usr/bin/env"));
    }

    #[test]
    fn parse_script_manifest_header() {
        let raw = "#!/usr/bin/env slime script run\n//! ```slime.toml\n//! [dependencies]\n//! fmt_lib = { path = \"./deps/fmt lib\" }\n//! ```\npub fn main() {}\n";
        let parsed = parse_script_source(raw).expect("valid header");
        let toml = parsed.manifest_toml.expect("manifest");
        assert!(toml.contains("./deps/fmt lib"));
    }
}
