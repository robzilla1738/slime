//! LLVM owns partitioning and the promotion of local symbols. Only immutable
//! bitcode can be reused. The runtime, C shim and final link are always fresh.
use super::{BuildRequest, Key, Module, TargetCpu};
use slime_llvm::{driver::NativeUnits, CodegenError};
use std::env;
use std::fs::{self, File};
use std::hash::Hash;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct Units {
    count: usize,
    cache: Option<(PathBuf, Key)>,
    hits: AtomicUsize,
}

impl Units {
    pub(crate) fn new(req: &BuildRequest, mir: &Module) -> Self {
        let cache = if req.reuse
            && !mir.contains_secrets
            && !req.debug
            && req.target_cpu != TargetCpu::Native
        {
            Self::cache(req).ok()
        } else {
            None
        };
        Self {
            count: req.codegen_units,
            cache,
            hits: AtomicUsize::new(0),
        }
    }

    fn cache(req: &BuildRequest) -> io::Result<(PathBuf, Key)> {
        let root = env::var_os("SLIME_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/slime")))
            .ok_or(io::ErrorKind::NotFound)?
            .join("llvm-units-v1");
        let mut key = Key::compiler("slime-units-v1")?;
        key.tool("llvm-split")?;
        let project = fs::canonicalize(req.file)?;
        let slot = blake3::hash(project.as_os_str().as_encoded_bytes());
        let root = root.join(format!("{:02x}", slot.as_bytes()[0] % 32));
        fs::create_dir_all(&root)?;
        Ok((root, key))
    }

    pub(crate) fn hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    fn object(&self, index: usize, clang: &Command, dir: &Path) -> Result<PathBuf, CodegenError> {
        let base = format!("unit{index}");
        let input = dir.join(&base);
        let object = dir.join(format!("{base}.o"));
        let entry = self.cache.as_ref().and_then(|(root, key)| {
            let mut hash = Key(key.0.clone());
            for arg in clang.get_args() {
                arg.hash(&mut hash);
            }
            hash.file(&input).ok()?;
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
            .arg(&input)
            .arg("-o")
            .arg(&object);
        run(&mut job, &base)?;
        if let Some((path, key)) = entry {
            let _ = store(&path, &key, &object);
        }
        Ok(object)
    }
}

impl NativeUnits for Units {
    fn compile(
        &self,
        clang: &Command,
        ir: &Path,
        dir: &Path,
    ) -> Result<Vec<PathBuf>, CodegenError> {
        // Keep input filenames independent of staging paths (also in bitcode).
        let split_bin = find_llvm_split()
            .ok_or_else(|| CodegenError::new(missing_llvm_split_message()))?;
        let mut split = Command::new(split_bin);
        split
            .current_dir(dir)
            .arg("-j")
            .arg(self.count.to_string())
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
        std::thread::scope(|scope| {
            let mut jobs = Vec::with_capacity(self.count);
            for index in 0..self.count {
                jobs.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || self.object(index, clang, dir))
                        .map_err(|e| {
                            CodegenError::new(format!("cannot start codegen worker: {e}"))
                        })?,
                );
            }
            jobs.into_iter()
                .map(|job| {
                    job.join()
                        .map_err(|_| CodegenError::new("codegen worker panicked"))?
                })
                .collect()
        })
    }
}

pub(crate) fn find_llvm_split() -> Option<PathBuf> {
    let name = format!("llvm-split{}", env::consts::EXE_SUFFIX);
    let dirs = env::var_os("PATH")?;
    env::split_paths(&dirs).map(|dir| dir.join(&name)).find(|path| {
        if !path.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        {
            true
        }
    })
}

pub(crate) fn missing_llvm_split_message() -> String {
    let hint = if cfg!(target_os = "macos") {
        "install LLVM with `brew install llvm` and add `$(brew --prefix llvm)/bin` to PATH"
    } else if cfg!(target_os = "linux") {
        "install your distribution's LLVM tools package matching clang (e.g. `apt install llvm`)"
    } else {
        "install the LLVM tools matching clang and ensure `llvm-split` is on PATH"
    };
    format!("`llvm-split` not found on PATH (required for --codegen-units > 1; {hint}, or pass --codegen-units 1)")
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

const MAX_OBJECT: u64 = 64 * 1024 * 1024;

fn restore(path: &Path, key: &blake3::Hash, object: &Path) -> io::Result<()> {
    let mut file = File::open(path)?;
    let mut expected = [0; 32];
    file.read_exact(&mut expected)?;
    let len = file.metadata()?.len();
    if !(33..=MAX_OBJECT + 32).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    io::copy(&mut file.take(MAX_OBJECT + 1), &mut File::create(object)?)?;
    if checksum(object, key)?.as_bytes() != &expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn store(path: &Path, key: &blake3::Hash, object: &Path) -> io::Result<()> {
    if object.metadata()?.len() > MAX_OBJECT {
        return Ok(());
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(checksum(object, key)?.as_bytes())?;
        io::copy(&mut File::open(object)?, &mut file)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
