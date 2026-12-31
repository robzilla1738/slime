//! Package-aware LLVM IR partitioning with content-addressed per-unit object
//! caching. Falls back to `llvm-split` (if present) or single-unit codegen when
//! IR contains constructs our partitioner declines (e.g. DWARF debug metadata).
use super::{BuildRequest, Key, Module, TargetCpu};
use flate2::{bufread::ZlibDecoder, write::ZlibEncoder, Compression};
use slime_llvm::{cgu, driver::NativeUnits, CodegenError};
use std::env;
use std::fs::{self, File};
use std::hash::Hash;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct Units<'a> {
    requested: Option<usize>,
    effective: AtomicUsize,
    cache_request: Option<&'a BuildRequest<'a>>,
    hits: AtomicUsize,
    is_windows: bool,
}

impl<'a> Units<'a> {
    pub(crate) fn new(req: &'a BuildRequest<'a>, mir: &Module, is_windows: bool) -> Self {
        let cache_request = (!mir.contains_secrets
            && !req.debug
            && req.target_cpu != TargetCpu::Native)
            .then_some(req);
        let initial = req.codegen_units.unwrap_or(1);
        Self {
            requested: req.codegen_units,
            effective: AtomicUsize::new(initial),
            cache_request,
            hits: AtomicUsize::new(0),
            is_windows,
        }
    }

    fn cache(req: &BuildRequest, is_windows: bool) -> io::Result<(PathBuf, Key)> {
        let root = env::var_os("SLIME_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/slime")))
            .or_else(|| env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("slime/cache")))
            .or_else(|| env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".cache/slime")))
            .ok_or(io::ErrorKind::NotFound)?
            .join("llvm-units-v2");
        let key = Key::compiler("slime-units-v2")?;
        let project = fs::canonicalize(req.file)?;
        let project_hash = blake3::hash(project.as_os_str().as_encoded_bytes());
        let profile = if req.release { "rel" } else { "dev" };
        let opt = req.opt.map_or("default", slime_llvm::OptLevel::as_flag);
        let mut cfg = blake3::Hasher::new();
        for part in [
            req.target_triple.unwrap_or(""),
            &format!("{:?}", req.target_cpu),
            if req.record { "rec" } else { "norec" },
            if req.fault_inject { "fi" } else { "nofi" },
            if is_windows { "win" } else { "unix" },
        ] {
            cfg.update(&(part.len() as u64).to_le_bytes());
            cfg.update(part.as_bytes());
        }
        let cfg_hex = cfg.finalize().to_hex();
        let slot = format!(
            "{}-{profile}-{}-{}",
            &project_hash.to_hex()[..16],
            opt.trim_start_matches('-'),
            &cfg_hex[..8],
        );
        let root = root.join(slot);
        fs::create_dir_all(&root)?;
        Ok((root, key))
    }

    pub(crate) fn hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    pub(crate) fn effective_count(&self) -> usize {
        self.effective.load(Ordering::Relaxed)
    }

    fn object(
        &self,
        index: usize,
        input: &Path,
        clang: &Command,
        dir: &Path,
        cache: Option<&(PathBuf, Key)>,
    ) -> Result<PathBuf, CodegenError> {
        let base = format!("unit{index}");
        let object = dir.join(format!("{base}.o"));
        let entry = cache.and_then(|(root, key)| {
            let mut hash = Key(key.0.clone());
            // `driver.rs` attaches `-ffile-prefix-map=<tmp>=/slime-build` using a
            // fresh staging directory per build; hash only the mapped destination
            // so warm LLVM unit caches still hit while non-staging maps bust.
            let dir_prefix = format!("-ffile-prefix-map={}=", dir.display());
            for arg in clang.get_args() {
                if let Some(dst) = arg.to_str().and_then(|s| s.strip_prefix(&dir_prefix)) {
                    format!("-ffile-prefix-map={dst}").hash(&mut hash);
                } else {
                    arg.hash(&mut hash);
                }
            }
            hash.file(input).ok()?;
            Some((root.join(&base), hash.0.finalize()))
        });
        if let Some((path, key)) = &entry {
            if restore(path, key, &object).is_ok() {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(object);
            }
        }
        let mut job = Command::new(clang.get_program());
        job.args(clang.get_args())
            .args(["-c", "-x", "ir"])
            .arg(input)
            .arg("-o")
            .arg(&object);
        run(&mut job, &base)?;
        if let Some((path, key)) = entry {
            let _ = store(&path, &key, &object);
        }
        Ok(object)
    }

    fn compile_inputs(&self, inputs: &[PathBuf], clang: &Command, dir: &Path) -> Result<Vec<PathBuf>, CodegenError> {
        self.effective.store(inputs.len(), Ordering::Relaxed);
        // Only a real partition uses object slots. Hash the compiler and
        // toolchain once here, before any worker looks up an object.
        let cache = self.cache_request.and_then(|req| Self::cache(req, self.is_windows).ok());
        let cache = cache.as_ref();
        std::thread::scope(|scope| {
            let workers = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(16)
                .min(inputs.len());
            let mut jobs = Vec::with_capacity(workers);
            for worker in 0..workers {
                jobs.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            (worker..inputs.len())
                                .step_by(workers)
                                .map(|index| (index, self.object(index, &inputs[index], clang, dir, cache)))
                                .collect::<Vec<_>>()
                        })
                        .map_err(|e| {
                            CodegenError::new(format!("cannot start codegen worker: {e}"))
                        })?,
                );
            }
            let mut outputs = Vec::with_capacity(inputs.len());
            for job in jobs {
                outputs.extend(job.join().map_err(|_| CodegenError::new("codegen worker panicked"))?);
            }
            outputs.sort_by_key(|(index, _)| *index);
            outputs.into_iter().map(|(_, result)| result).collect()
        })
    }
}

impl NativeUnits for Units<'_> {
    fn compile(
        &self,
        clang: &Command,
        ir: &Path,
        dir: &Path,
    ) -> Result<Vec<PathBuf>, CodegenError> {
        let llvm_ir = fs::read_to_string(ir)
            .map_err(|e| CodegenError::new(format!("failed to read {}: {e}", ir.display())))?;
        let desired = self
            .requested
            // Partitioning must be independent of the build host's CPU count.
            // Limit concurrent workers separately so small hosts keep bounded load.
            .unwrap_or_else(|| cgu::auto_codegen_units(&llvm_ir, 8));
        if desired <= 1 {
            self.effective.store(1, Ordering::Relaxed);
            return Ok(Vec::new());
        }

        let renames_path = dir.join("cgu.renames");
        let _ = fs::remove_file(&renames_path);
        if let Some(cgu::PartitionedIr { units: parts, renames }) =
            cgu::partition_module_ir_with_renames(&llvm_ir, desired, self.is_windows)?
        {
            if parts.len() <= 1 {
                self.effective.store(1, Ordering::Relaxed);
                return Ok(Vec::new());
            }
            if !renames.is_empty() {
                let mut text = String::new();
                for (orig, mangled) in &renames {
                    if !orig.contains(['\t', '\r', '\n']) && !mangled.contains(['\t', '\r', '\n']) {
                        text.push_str(orig);
                        text.push('\t');
                        text.push_str(mangled);
                        text.push('\n');
                    }
                }
                if !text.is_empty() {
                    fs::write(&renames_path, text)
                        .map_err(|e| CodegenError::new(format!("failed to write {}: {e}", renames_path.display())))?;
                }
            }
            let mut inputs = Vec::with_capacity(parts.len());
            for (index, text) in parts.iter().enumerate() {
                let path = dir.join(format!("unit{index}.ll"));
                fs::write(&path, text)
                    .map_err(|e| CodegenError::new(format!("failed to write {}: {e}", path.display())))?;
                inputs.push(path);
            }
            return self.compile_inputs(&inputs, clang, dir);
        }

        let Some(split_bin) = find_llvm_split() else {
            self.effective.store(1, Ordering::Relaxed);
            return Ok(Vec::new());
        };
        let mut split = Command::new(split_bin);
        split
            .current_dir(dir)
            .arg("-j")
            .arg(desired.to_string())
            .args(["-o", "unit"]);
        if ir.parent() == Some(dir) {
            split.arg(
                ir.file_name()
                    .ok_or_else(|| CodegenError::new("missing IR filename"))?,
            );
        } else {
            split.arg(
                ir.canonicalize()
                    .map_err(|e| CodegenError::new(e.to_string()))?,
            );
        }
        run(&mut split, "llvm-split")?;
        let inputs: Vec<PathBuf> = (0..desired).map(|i| dir.join(format!("unit{i}"))).collect();
        self.compile_inputs(&inputs, clang, dir)
    }
}

pub(crate) fn find_llvm_split() -> Option<PathBuf> {
    let name = format!("llvm-split{}", env::consts::EXE_SUFFIX);
    let dirs = env::var_os("PATH")?;
    env::split_paths(&dirs).map(|dir| dir.join(&name)).find(|path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.is_file() && path.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        {
            path.is_file()
        }
    })
}

fn run(command: &mut Command, label: &str) -> Result<(), CodegenError> {
    let output = command
        .output()
        .map_err(|e| CodegenError::new(format!("{label}: {e}")))?;
    if !output.status.success() {
        return Err(CodegenError::new(format!(
            "{label} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

// A single atomic file per slot. Validate the private copy actually linked,
// including its key, even if another build replaces the entry concurrently.
fn checksum(path: &Path, key: &blake3::Hash) -> io::Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    hash.update(key.as_bytes());
    hash.update_reader(File::open(path)?)?;
    Ok(hash.finalize())
}

// One stream per unit keeps independent hits and atomic replacement. No raw
// copy lives beside the encoded bytes. The checksum still covers the object
// passed to the linker, including the input and compiler identity.
const FORMAT: &[u8; 4] = b"SLZ1";
const MAX_OBJECT: u64 = 64 * 1024 * 1024;

static NEXT_TMP_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn unique_tmp_path(target: &Path) -> PathBuf {
    let seq = NEXT_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    target.with_extension(format!("{}.{nanos}.{seq}.tmp", std::process::id()))
}

fn restore(path: &Path, key: &blake3::Hash, object: &Path) -> io::Result<()> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut file = opts.open(path)?;
    let mut format = [0; 4];
    file.read_exact(&mut format)?;
    if &format != FORMAT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut expected = [0; 32];
    file.read_exact(&mut expected)?;
    let tmp = unique_tmp_path(object);
    let result = (|| {
        let mut decoder = ZlibDecoder::new(BufReader::new(file));
        let mut out = File::create_new(&tmp)?;
        let len = io::copy(&mut decoder.by_ref().take(MAX_OBJECT + 1), &mut out)?;
        drop(out);
        if !(1..=MAX_OBJECT).contains(&len)
            || decoder.total_in() + 36 != decoder.get_ref().get_ref().metadata()?.len()
            || checksum(&tmp, key)?.as_bytes() != &expected
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs::rename(&tmp, object)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn store(path: &Path, key: &blake3::Hash, object: &Path) -> io::Result<()> {
    if object.metadata()?.len() > MAX_OBJECT {
        return Ok(());
    }
    let tmp = unique_tmp_path(path);
    let mut file = File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(FORMAT)?;
        file.write_all(checksum(object, key)?.as_bytes())?;
        let mut encoder = ZlibEncoder::new(file, Compression::fast());
        io::copy(&mut File::open(object)?, &mut encoder)?;
        encoder.finish()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_object_data_is_compact_and_restored_exactly() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("slime-unit-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let source = dir.join("object");
        let entry = dir.join("unit0");
        let restored = dir.join("restored");
        let key = blake3::hash(b"unchanged input");
        let data = b"repeated object sections and symbol names".repeat(1024);
        fs::write(&source, &data)?;
        store(&entry, &key, &source)?;
        assert!(entry.metadata()?.len() < data.len() as u64 / 2);
        restore(&entry, &key, &restored)?;
        assert_eq!(fs::read(&restored)?, data);
        assert!(restore(&entry, &blake3::hash(b"different input"), &restored).is_err());
        let mut packed = fs::read(&entry)?;
        packed.truncate(packed.len() / 2);
        fs::write(&entry, packed)?;
        assert!(restore(&entry, &key, &restored).is_err());
        fs::remove_dir_all(dir)
    }
}
