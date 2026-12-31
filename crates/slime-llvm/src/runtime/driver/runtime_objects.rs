//! Compile independent IR and C inputs with bounded concurrency. Link in source
//! order, and reap every child before returning even when one compiler fails.
use super::CodegenError;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

// Large network and store sources used to occupy different batches. Start
// them first, keeping source indices for deterministic link and error order.
pub(super) fn compile_order(sources: &[PathBuf]) -> Vec<usize> {
    let mut order: Vec<_> = (0..sources.len()).collect();
    order.sort_by_cached_key(|&i| {
        std::cmp::Reverse(sources[i].metadata().map_or(0, |file| file.len()))
    });
    order
}

pub(crate) fn compile(
    clang: &Command,
    dir: &Path,
    sources: &[PathBuf],
    flags: &[String],
    extra_c_flags: &[String],
    threaded: bool,
    recording: bool,
) -> Result<Vec<PathBuf>, CodegenError> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let objects: Vec<_> = (0..sources.len())
        .map(|i| dir.join(format!("bridge{i}.o")))
        .collect();
    let order = compile_order(sources);
    let next = AtomicUsize::new(0);
    let compile_one = |i: usize| {
        let path = &sources[i];
        let mut cmd = Command::new(clang.get_program());
        for (key, val) in clang.get_envs() {
            match val {
                Some(v) => {
                    cmd.env(key, v);
                }
                None => {
                    cmd.env_remove(key);
                }
            }
        }
        cmd.args(clang.get_args());
        if path.extension().is_some_and(|ext| ext == "ll") {
            cmd.args(["-x", "ir"]);
        } else {
            cmd.args(["-x", "c", "-std=c11", "-I"])
                .arg(dir)
                .args(flags)
                .args(extra_c_flags);
            if recording {
                cmd.arg("-DSLIME_RECORD_HEAP=1");
            }
        }
        if threaded {
            cmd.arg("-pthread");
        }
        let output = cmd.arg("-c").arg(path).arg("-o").arg(&objects[i]).output();
        match output {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(CodegenError::new(format!(
                "clang failed to compile {}:\n{}",
                path.display(),
                String::from_utf8_lossy(&out.stderr)
            ))),
            Err(err) => Err(CodegenError::new(format!(
                "cannot compile {}: {err}",
                path.display()
            ))),
        }
    };
    let worker = || {
        let mut failures = Vec::new();
        while let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Err(error) = compile_one(i) {
                failures.push((i, error));
            }
        }
        failures
    };
    let failures = std::thread::scope(|scope| {
        let mut helpers = Vec::new();
        for _ in 1..workers.min(sources.len()) {
            let handle = std::thread::Builder::new()
                .spawn_scoped(scope, worker)
                .map_err(|e| CodegenError::new(format!("cannot start compiler worker: {e}")))?;
            helpers.push(handle);
        }
        let mut failures = worker();
        for helper in helpers {
            failures.extend(helper.join().expect("compiler worker panicked"));
        }
        Ok::<_, CodegenError>(failures)
    })?;
    if let Some((_, error)) = failures.into_iter().min_by_key(|(i, _)| *i) {
        return Err(error);
    }
    Ok(objects)
}
