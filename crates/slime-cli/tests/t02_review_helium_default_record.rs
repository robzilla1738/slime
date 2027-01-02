//! Independent blind adversarial tests for T02 default-on `RecordMode::Failed`
//! on arbitrary effectful `main()` in `slime run` (`commands/run/mod.rs`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_t02_rev_helium_{tag}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn slimerun_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(slimerun_files(&path));
        } else if path.extension().is_some_and(|e| e == "slimerun") {
            out.push(path);
        }
    }
    out
}

#[test]
fn t02_pure_and_happy_effectful_main_emit_zero_recordings() {
    let dir = temp_dir("clean");
    let pure_ok = dir.join("pure_ok.slime");
    let pure_nz = dir.join("pure_nz.slime");
    let pure_trap = dir.join("pure_trap.slime");
    let eff_ok = dir.join("eff_ok.slime");
    fs::write(&pure_ok, "pub fn main() -> i32 { 0i32 }\n").expect("write pure_ok");
    fs::write(&pure_nz, "pub fn main() -> i32 { 3i32 }\n").expect("write pure_nz");
    fs::write(&pure_trap, "pub fn main() -> i32 {\n    assert false\n    0i32\n}\n")
        .expect("write pure_trap");
    fs::write(
        &eff_ok,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    0i32\n}\n",
    )
    .expect("write eff_ok");

    for (src, expect_ok) in [
        (&pure_ok, true),
        (&pure_nz, true),
        (&pure_trap, false),
        (&eff_ok, true),
    ] {
        let out = Command::new(slime_bin())
            .current_dir(&dir)
            .args(["run", src.to_str().expect("utf8"), "--json"])
            .output()
            .expect("run");
        assert_eq!(out.status.success(), expect_ok, "src={src:?} stderr={}", String::from_utf8_lossy(&out.stderr));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains("\"recorded\""),
            "default mode must not expose explicit recorded field: {stdout}"
        );
    }
    assert!(
        slimerun_files(&dir).is_empty(),
        "pure and happy effectful main must emit 0 .slimerun files: {:?}",
        slimerun_files(&dir)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn t02_effectful_main_nonzero_and_trap_record_slmrun01_and_respect_no_record_and_explicit_record() {
    let dir = temp_dir("fail");
    let eff_nz = dir.join("eff_nz.slime");
    let eff_trap = dir.join("eff_trap.slime");
    fs::write(
        &eff_nz,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    7i32\n}\n",
    )
    .expect("write eff_nz");
    fs::write(
        &eff_trap,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    assert false\n    0i32\n}\n",
    )
    .expect("write eff_trap");

    // 1. Default-on nonzero exit writes valid SLMRUN01 file.
    let nz_out = dir.join("nz.slimerun");
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args([
            "run",
            eff_nz.to_str().expect("utf8"),
            "--record-out",
            nz_out.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run eff_nz");
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let nz_bytes = fs::read(&nz_out).expect("nz.slimerun written");
    assert!(nz_bytes.starts_with(b"SLMRUN01"), "bad magic in nz.slimerun");
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("\"recorded\""),
        "default mode must keep JSON golden shape without recorded key: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    // 2. Default-on trap writes valid SLMRUN01 file.
    let trap_out = dir.join("trap.slimerun");
    let out = Command::new(slime_bin())
        .current_dir(&dir)
        .args([
            "run",
            eff_trap.to_str().expect("utf8"),
            "--record-out",
            trap_out.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run eff_trap");
    assert!(!out.status.success());
    let trap_bytes = fs::read(&trap_out).expect("trap.slimerun written");
    assert!(trap_bytes.starts_with(b"SLMRUN01"), "bad magic in trap.slimerun");

    // 3. --no-record suppresses both nonzero and trap recordings.
    let no_dir = temp_dir("norec");
    let no_nz = no_dir.join("no_nz.slimerun");
    let no_trap = no_dir.join("no_trap.slimerun");
    let _ = Command::new(slime_bin())
        .current_dir(&no_dir)
        .args([
            "run",
            eff_nz.to_str().expect("utf8"),
            "--no-record",
            "--record-out",
            no_nz.to_str().expect("utf8"),
        ])
        .output()
        .expect("run no-record nz");
    let _ = Command::new(slime_bin())
        .current_dir(&no_dir)
        .args([
            "run",
            eff_trap.to_str().expect("utf8"),
            "--no-record",
            "--record-out",
            no_trap.to_str().expect("utf8"),
        ])
        .output()
        .expect("run no-record trap");
    assert!(!no_nz.exists() && !no_trap.exists() && slimerun_files(&no_dir).is_empty());

    // 4. Explicit --record failed preserves existing service-ABI validation on non-service main().
    let exp_dir = temp_dir("explicit");
    let exp_out = exp_dir.join("exp.slimerun");
    let out = Command::new(slime_bin())
        .current_dir(&exp_dir)
        .args([
            "run",
            eff_nz.to_str().expect("utf8"),
            "--record",
            "failed",
            "--record-out",
            exp_out.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run explicit --record failed");
    assert!(!out.status.success(), "explicit --record failed must keep service-ABI check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT"),
        "expected E_INCONCLUSIVE_UNSUPPORTED_EFFECT, got: {stderr}"
    );

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&no_dir);
    let _ = fs::remove_dir_all(&exp_dir);
}
