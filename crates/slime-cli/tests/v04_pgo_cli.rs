//! End-to-end CLI tests for `--pgo-generate` and `--pgo-use`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime_v04_cli_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn cli_pgo_flags_generate_use_and_reject_invalid_inputs() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let dir = temp_dir("e2e");
    let src = dir.join("prog.slime");
    fs::write(
        &src,
        r#"
fn step(mode: i32, x: i64) -> i64 {
    let mut acc = 0i64
    let mut k = 0i32
    while k < 2i32 {
        if mode == 0i32 {
            acc = acc + x + 7i64
        } else {
            acc = acc + x * 3i64
        }
        k = k + 1i32
    }
    return acc
}

pub fn main() -> i32 {
    let mut i = 0i32
    let mut acc = 0i64
    while i < 40i32 {
        acc = acc + step(0i32, i.to_i64())
        i = i + 1i32
    }
    acc = acc + step(1i32, 9i64)
    println(acc)
    return 0i32
}
"#,
    )
    .expect("write prog.slime");

    // Mutually exclusive / target / release guards.
    let bad1 = Command::new(slime)
        .args(["build", src.to_str().expect("utf8"), "--release", "--pgo-generate", "--pgo-use", "x.pgo"])
        .output()
        .expect("run bad1");
    assert_eq!(bad1.status.code(), Some(2));

    let bad2 = Command::new(slime)
        .args(["build", src.to_str().expect("utf8"), "--pgo-use", "x.pgo"])
        .output()
        .expect("run bad2");
    assert_eq!(bad2.status.code(), Some(2));

    let bad3 = Command::new(slime)
        .args(["build", src.to_str().expect("utf8"), "--target", "web", "--release", "--pgo-generate"])
        .output()
        .expect("run bad3");
    assert_eq!(bad3.status.code(), Some(2));

    // Baseline release build.
    let base_out = dir.join("base");
    let base_build = Command::new(slime)
        .args(["build", src.to_str().expect("utf8"), "--release", "--out", base_out.to_str().expect("utf8"), "--json"])
        .output()
        .expect("build baseline");
    assert!(base_build.status.success(), "{}", String::from_utf8_lossy(&base_build.stderr));
    let base_run = Command::new(base_out.join("prog")).output().expect("run baseline");
    assert!(base_run.status.success());

    // Instrumented build -> run -> capture profile.
    let gen_out = dir.join("gen");
    let gen_build = Command::new(slime)
        .args(["build", src.to_str().expect("utf8"), "--release", "--pgo-generate", "--out", gen_out.to_str().expect("utf8"), "--json"])
        .output()
        .expect("build gen");
    assert!(gen_build.status.success(), "{}", String::from_utf8_lossy(&gen_build.stderr));
    let gen_json = String::from_utf8_lossy(&gen_build.stdout);
    assert!(gen_json.contains("\"pgo_mode\":\"generate\""), "missing pgo_mode in {gen_json}");

    let pgo_file = dir.join("day1.pgo");
    let gen_run = Command::new(gen_out.join("prog"))
        .env("SLIME_PGO_OUT", &pgo_file)
        .env("LLVM_PROFILE_FILE", dir.join("%p-%m.profraw"))
        .output()
        .expect("run gen");
    assert!(gen_run.status.success());
    assert_eq!(gen_run.stdout, base_run.stdout);
    assert!(pgo_file.is_file());

    // Tuned build using captured profile.
    let use_out = dir.join("use");
    let use_build = Command::new(slime)
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--release",
            "--pgo-use",
            pgo_file.to_str().expect("utf8"),
            "--out",
            use_out.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("build use");
    assert!(use_build.status.success(), "{}", String::from_utf8_lossy(&use_build.stderr));
    let use_json = String::from_utf8_lossy(&use_build.stdout);
    assert!(use_json.contains("\"pgo_mode\":\"use\""), "missing pgo_mode in {use_json}");
    assert!(use_json.contains("\"pgo_sha256\":\""), "missing pgo_sha256 in {use_json}");

    let use_run = Command::new(use_out.join("prog")).output().expect("run tuned");
    assert!(use_run.status.success());
    assert_eq!(use_run.stdout, base_run.stdout);

    // Tampered profile rejected cleanly.
    let bad_pgo = dir.join("tampered.pgo");
    let text = fs::read_to_string(&pgo_file).expect("read pgo");
    fs::write(&bad_pgo, text.replacen("step 41", "step 99999", 1)).expect("write tampered");
    let bad_build = Command::new(slime)
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--release",
            "--pgo-use",
            bad_pgo.to_str().expect("utf8"),
            "--out",
            dir.join("bad_out").to_str().expect("utf8"),
        ])
        .output()
        .expect("build tampered");
    assert!(!bad_build.status.success());

    // Foreign-target SLMRUN02 recording rejected cleanly by --pgo-use.
    let foreign_triple = if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        "x86_64-unknown-linux-gnu"
    } else {
        "arm64-apple-darwin"
    };
    let foreign_hdr = format!(
        r#"{{"format_version":2,"target_triple":"{foreign_triple}","complete":true,"dropped_events":0}}"#
    );
    let mut foreign_csum = 0xcbf2_9ce4_8422_2325u64;
    for b in foreign_hdr.bytes() {
        foreign_csum ^= u64::from(b);
        foreign_csum = foreign_csum.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    let mut foreign_bytes = Vec::from(*b"SLMRUN02");
    foreign_bytes.extend_from_slice(&(foreign_hdr.len() as u32).to_le_bytes());
    foreign_bytes.extend_from_slice(&foreign_csum.to_le_bytes());
    foreign_bytes.extend_from_slice(foreign_hdr.as_bytes());
    let foreign_file = dir.join("foreign.slimerun");
    fs::write(&foreign_file, foreign_bytes).expect("write foreign SLMRUN02");
    let foreign_build = Command::new(slime)
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--release",
            "--pgo-use",
            foreign_file.to_str().expect("utf8"),
            "--out",
            dir.join("foreign_out").to_str().expect("utf8"),
        ])
        .output()
        .expect("build foreign SLMRUN02");
    assert!(!foreign_build.status.success(), "foreign-target SLMRUN02 must fail closed");
    let foreign_err = String::from_utf8_lossy(&foreign_build.stderr);
    assert!(
        foreign_err.contains("incompatible"),
        "expected incompatible-target error, got: {foreign_err}"
    );

    fs::remove_dir_all(&dir).expect("cleanup temp dir");
}
