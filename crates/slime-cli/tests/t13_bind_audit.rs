//! Integration test ensuring a standalone copied `slime` binary works outside the git
//! checkout when building and running a `trusted = true`, `links = ["z"]` package.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slime_t13_standalone_{label}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn p(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

#[test]
fn standalone_slime_binary_builds_and_runs_trusted_links_outside_repo() {
    let tmp = TempDir::new("links_z");
    let bin_dir = tmp.0.join("bin");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let bin_name = if cfg!(windows) { "slime.exe" } else { "slime" };
    let standalone = bin_dir.join(bin_name);
    fs::copy(env!("CARGO_BIN_EXE_slime"), &standalone).expect("copy slime binary");

    let pkg = tmp.0.join("zlib_app");
    fs::create_dir_all(&pkg).expect("mkdir pkg");
    let system_lib = if cfg!(windows) { "kernel32" } else { "z" };
    fs::write(
        pkg.join("slime.toml"),
        format!(
            "[package]\nname = \"zlib_app\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"{system_lib}\"]\n"
        ),
    )
    .expect("write slime.toml");
    fs::write(
        pkg.join("lib.slime"),
        "pub fn main() -> i32 { 42 }\ntest \"ok\" { assert(main() == 42) }\n",
    )
    .expect("write lib.slime");

    let out_dir = tmp.0.join("out");
    let build = Command::new(&standalone)
        .current_dir(&tmp.0)
        .args(["build", p(&pkg), "--target", "native", "--out", p(&out_dir)])
        .output()
        .expect("run standalone slime build");
    assert!(
        build.status.success(),
        "standalone build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let exe = out_dir.join(if cfg!(windows) { "zlib_app.exe" } else { "zlib_app" });
    let exec = Command::new(&exe)
        .current_dir(&tmp.0)
        .output()
        .expect("exec built binary");
    assert!(exec.status.success(), "built binary exited {}", exec.status);

    let rec_dir = tmp.0.join("out_record");
    let rec_build = Command::new(&standalone)
        .current_dir(&tmp.0)
        .args(["build", p(&pkg), "--target", "native", "--record", "--out", p(&rec_dir)])
        .output()
        .expect("run standalone slime build --record");
    assert!(
        rec_build.status.success(),
        "standalone --record build failed:\n{}\n{}",
        String::from_utf8_lossy(&rec_build.stdout),
        String::from_utf8_lossy(&rec_build.stderr)
    );
    let rec_exe = rec_dir.join(if cfg!(windows) { "zlib_app.exe" } else { "zlib_app" });
    let rec_exec = Command::new(&rec_exe)
        .current_dir(&tmp.0)
        .output()
        .expect("exec built --record binary");
    assert!(rec_exec.status.success(), "built --record binary exited {}", rec_exec.status);

    // Confirm `-l<lib>` is forwarded through `slime_llvm::driver::compile_native_with_links`.
    let missing_pkg = tmp.0.join("missing_app");
    fs::create_dir_all(&missing_pkg).expect("mkdir missing_pkg");
    fs::write(
        missing_pkg.join("slime.toml"),
        "[package]\nname = \"missing_app\"\nversion = \"0.1.0\"\ntrusted = true\nlinks = [\"slime_nonexistent_xyz_lib\"]\n",
    )
    .expect("write missing slime.toml");
    fs::write(missing_pkg.join("lib.slime"), "pub fn main() -> i32 { 1 }\n").expect("write missing lib");
    let missing_out = tmp.0.join("missing_out");
    let missing = Command::new(&standalone)
        .current_dir(&tmp.0)
        .args(["build", p(&missing_pkg), "--target", "native", "--out", p(&missing_out)])
        .output()
        .expect("run standalone missing build");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&missing.stdout),
        String::from_utf8_lossy(&missing.stderr)
    );
    assert!(!missing.status.success(), "expected failure for missing lib:\n{combined}");
    assert!(
        combined.contains("native link failed") && combined.contains("slime_nonexistent_xyz_lib"),
        "unexpected error:\n{combined}"
    );
}
