//! Compile independent capability bridges in bounded batches. Link in source
//! order, and reap every child before returning even when one compiler fails.
use super::CodegenError;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    for (inputs, outputs) in sources.chunks(workers).zip(objects.chunks(workers)) {
        let children: Vec<_> = inputs
            .iter()
            .zip(outputs)
            .map(|(src, obj)| {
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
                cmd.args(clang.get_args())
                    .args(["-x", "c", "-std=c11", "-I"])
                    .arg(dir)
                    .args(flags)
                    .args(extra_c_flags);
                if threaded {
                    cmd.arg("-pthread");
                }
                if recording {
                    cmd.arg("-DSLIME_RECORD_HEAP=1");
                }
                cmd.arg("-c")
                    .arg(src)
                    .arg("-o")
                    .arg(obj)
                    .stderr(Stdio::piped())
                    .spawn()
            })
            .collect();
        let mut result = Ok(());
        for (path, child) in inputs.iter().zip(children) {
            let checked = match child.and_then(|child| child.wait_with_output()) {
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
            };
            result = result.and(checked);
        }
        result?;
    }
    Ok(objects)
}
