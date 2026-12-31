//! Exercise the Windows object writer even when CI runs on a Unix host.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn archive_member(archive: &Path, name: &str) -> Vec<u8> {
    let result = Command::new("llvm-ar")
        .arg("p")
        .arg(archive)
        .arg(name)
        .output()
        .expect("read COFF archive");
    assert!(
        result.status.success() && !result.stdout.is_empty(),
        "missing {name}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn check_coff(bytes: &[u8]) {
    assert!(bytes.len() >= 20);
    assert_eq!(&bytes[..2], &0x8664u16.to_le_bytes(), "expected x64 COFF");
    assert_eq!(&bytes[4..8], &[0; 4], "COFF TimeDateStamp must be zero");
}

#[test]
fn windows_library_has_reproducible_ir_and_math_objects() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("coff-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let src = root.join("math.slime");
    fs::write(&src, "pub fn rem(x: f32, y: f32) -> f32 { x % y }\n").unwrap();
    let out = root.join("out");
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("build")
        .arg(src)
        .args([
            "--lib",
            "--release",
            "--target",
            "native",
            "--target-triple",
            "x86_64-pc-windows-msvc",
            "--out",
        ])
        .arg(&out)
        .output()
        .expect("build Windows library");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let object = fs::read(out.join("libmath.o")).unwrap();
    check_coff(&object);
    let archive = out.join("libmath.a");
    assert_eq!(archive_member(&archive, "libmath.o"), object);
    check_coff(&archive_member(&archive, "slime_math_fmod.o"));
    fs::remove_dir_all(root).unwrap();
}
