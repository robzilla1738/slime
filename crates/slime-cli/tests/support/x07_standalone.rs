//! Link the generated Slime DSP and math routines into a native standalone host.
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn build_standalone(
    root: &Path,
    src: &Path,
    c_dir: &Path,
    stem: &str,
    effect: bool,
) -> PathBuf {
    let exe = c_dir.join(format!("standalone{}", std::env::consts::EXE_SUFFIX));
    let cr = root.join("crates/slime-llvm/src/wasm_math/cr");
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wno-override-module"])
        .arg(if effect {
            "-DX07_HOST_EFFECT"
        } else {
            "-DX07_HOST_SYNTH"
        })
        .arg("-I")
        .arg(c_dir)
        .arg("-I")
        .arg(&cr);
    if cfg!(all(windows, target_env = "msvc")) {
        cc.arg("-D_CRT_SECURE_NO_WARNINGS")
            .arg("-I")
            .arg(root.join("runtime/win32-compat"));
    }
    cc.arg(src).arg(c_dir.join(format!("{stem}.ll")));
    for unit in ["f32", "f64", "bf", "fma", "fmod", "half"] {
        cc.arg(cr.join(format!("slime_math_{unit}.c")));
    }
    if !cfg!(all(windows, target_env = "msvc")) {
        cc.arg("-pthread");
    }
    if !cfg!(windows) {
        cc.arg("-lm");
    }
    let result = cc
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("compile standalone host");
    assert!(
        result.status.success(),
        "standalone compile failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    exe
}
