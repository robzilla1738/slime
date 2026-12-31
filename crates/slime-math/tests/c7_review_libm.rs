//! A single native caller needs both half-math and SIMD reference functions.
#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn link_simd_and_half_references_together_without_builtins() {
    let exe = std::env::temp_dir().join(format!("math-reference-{}", std::process::id()));
    let mut clang = Command::new("clang")
        .args(["-std=c11", "-fno-builtin", "-x", "c", "-", "-lm", "-o"])
        .arg(&exe)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start native compiler");
    clang
        .stdin
        .take()
        .expect("source pipe")
        .write_all(
            br#"
#include <math.h>
int main(void) {
    volatile float x = 4.0f;
    return fmaf(x, 2.0f, 3.0f) + sqrt(x) != 13.0;
}
"#,
        )
        .expect("write native source");
    assert!(clang.wait().expect("native link").success());
    assert!(Command::new(&exe).status().expect("run host").success());
    std::fs::remove_file(exe).expect("clean up host");
}
