//! Exercise the Windows object writer even when CI runs on a Unix host.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn check_coff(bytes: &[u8]) {
    assert!(bytes.len() >= 20);
    assert_eq!(&bytes[..2], &0x8664u16.to_le_bytes(), "expected x64 COFF");
    assert_eq!(&bytes[4..8], &[0; 4], "COFF TimeDateStamp must be zero");
}

fn check_archive(triple: &str, check_object: fn(&[u8])) {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after Unix epoch")
        .as_nanos();
    let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("coff-{}-{seq}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("create source directory");
    let src = root.join("math.slime");
    fs::write(&src, "pub fn rem(x: f32, y: f32) -> f32 { x % y }\n").expect("write math fixture");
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
            triple,
            "--out",
        ])
        .arg(&out)
        .output()
        .expect("build native library");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let object = fs::read(out.join("libmath.o")).expect("read standalone object");
    check_object(&object);
    let status = Command::new("llvm-ar")
        .current_dir(&root)
        .args(["x", "out/libmath.a"])
        .status()
        .expect("extract native archive");
    assert!(status.success());
    assert_eq!(
        fs::read(root.join("libmath.o")).expect("read archived object"),
        object
    );
    check_object(&fs::read(root.join("slime_math_fmod.o")).expect("read archived math helper"));
    fs::remove_dir_all(root).expect("clean up test outputs");
}

#[test]
fn windows_library_has_reproducible_ir_and_math_objects() {
    check_archive("x86_64-pc-windows-msvc", check_coff);
}

#[test]
fn linux_library_retains_elf_ir_and_math_objects() {
    check_archive("x86_64-unknown-linux-gnu", |bytes| {
        assert!(bytes.starts_with(b"\x7fELF"));
    });
}
