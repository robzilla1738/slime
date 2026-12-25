use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn find_slime_bin(repo_root: &Path) -> PathBuf {
    if let Some(val) = env::var_os("SLIME") {
        return PathBuf::from(val);
    }
    let debug = repo_root.join("target/debug/slime");
    let release = repo_root.join("target/release/slime");
    match (debug.is_file(), release.is_file()) {
        (true, true) => {
            if mtime(&debug) >= mtime(&release) {
                debug
            } else {
                release
            }
        }
        (true, false) => debug,
        (false, true) => release,
        (false, false) => panic!(
            "slime CLI not found at {} or {} (set SLIME env var)",
            debug.display(),
            release.display()
        ),
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let pkg_dir = manifest_dir.parent().expect("apps/order_service");
    let repo_root = pkg_dir
        .parent()
        .and_then(Path::parent)
        .expect("repo root");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));

    let slime_toml = pkg_dir.join("slime.toml");
    let slime_lib = pkg_dir.join("src/lib.slime");
    println!("cargo:rerun-if-changed={}", slime_toml.display());
    println!("cargo:rerun-if-changed={}", slime_lib.display());
    println!("cargo:rerun-if-env-changed=SLIME");

    // Stage into OUT_DIR so `slime build` never writes `slime.lock` into the source tree.
    let staged_pkg = out_dir.join("slime_pkg");
    let staged_src = staged_pkg.join("src");
    let c_out = out_dir.join("slime_c");
    fs::create_dir_all(&staged_src).expect("create staged src");
    fs::create_dir_all(&c_out).expect("create c out");
    fs::copy(&slime_toml, staged_pkg.join("slime.toml")).expect("copy slime.toml");
    fs::copy(&slime_lib, staged_src.join("lib.slime")).expect("copy lib.slime");

    let slime = find_slime_bin(repo_root);
    let status = Command::new(&slime)
        .args([
            "build",
            &staged_pkg.to_string_lossy(),
            "--target",
            "c",
            "--lib",
            "--release",
            "--out",
            &c_out.to_string_lossy(),
        ])
        .status()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", slime.display()));
    assert!(
        status.success(),
        "slime build --target c --lib --release failed with {status}"
    );

    println!("cargo:rustc-link-search=native={}", c_out.display());
    println!("cargo:rustc-link-lib=static=order_service");
}
