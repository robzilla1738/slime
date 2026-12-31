//! Compile the normal and adversarial CLAP hosts with identical platform settings.
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn build_clap_host(root: &Path, src: &Path, dir: &Path) -> PathBuf {
    let host = dir.join(format!("clap_host{}", std::env::consts::EXE_SUFFIX));
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror"])
        .arg("-I")
        .arg(root.join("tools/audio"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-clap"))
        .arg("-I")
        .arg(root.join("runtime/slime-rt-clap/include"));
    if cfg!(windows) {
        // clap_entry belongs to the DLL. The host only looks up its address.
        cc.args(["-D_CRT_SECURE_NO_WARNINGS", "-DCLAP_EXPORT="]);
        if cfg!(target_env = "msvc") {
            cc.arg("-I").arg(root.join("runtime/win32-compat"));
        }
    }
    cc.arg(src);
    if !cfg!(all(windows, target_env = "msvc")) {
        cc.arg("-pthread");
    }
    if !cfg!(windows) {
        cc.args(["-ldl", "-lm"]);
    }
    let result = cc.arg("-o").arg(&host).output().expect("compile CLAP host");
    assert!(
        result.status.success(),
        "CLAP host compile failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    host
}
