//! T02 verification: default-on `RecordMode::Failed` for arbitrary effectful `main()`,
//! opt-out via `--no-record`, and zero recordings/JSON drift for pure `main()`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_slime"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_t02_default_main_{tag}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn default_record_failed_covers_effectful_main_and_skips_pure_or_opt_out() {
    let dir = temp_dir("modes");
    let pure = dir.join("pure.slime");
    let eff_ok = dir.join("eff_ok.slime");
    let eff_fail = dir.join("eff_fail.slime");
    let eff_trap = dir.join("eff_trap.slime");

    fs::write(&pure, "pub fn main() -> i32 { 0i32 }\n").expect("write pure");
    fs::write(
        &eff_ok,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    0i32\n}\n",
    )
    .expect("write eff_ok");
    fs::write(
        &eff_fail,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    3i32\n}\n",
    )
    .expect("write eff_fail");
    fs::write(
        &eff_trap,
        "pub fn main() -> i32 uses { Clock } {\n    let _t = Clock.now_ns()\n    let z = 0i32\n    1i32 / z\n}\n",
    )
    .expect("write eff_trap");

    let pure_out = Command::new(slime_bin())
        .args(["run", pure.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run pure");
    assert!(pure_out.status.success(), "{}", String::from_utf8_lossy(&pure_out.stderr));
    let pure_stdout = String::from_utf8_lossy(&pure_out.stdout);
    assert!(!pure_stdout.contains("recording"), "unexpected recording key: {pure_stdout}");
    assert!(!dir.join(".slime/runs").exists(), "pure main must create zero recording files");

    let ok_out = Command::new(slime_bin())
        .args(["run", eff_ok.to_str().expect("utf8"), "--json"])
        .output()
        .expect("run eff_ok");
    assert!(ok_out.status.success(), "{}", String::from_utf8_lossy(&ok_out.stderr));
    assert!(!dir.join(".slime/runs").exists(), "succeeding effectful main must write nothing");

    // Failing effectful main() returns non-zero without hitting E_INCONCLUSIVE_UNSUPPORTED_EFFECT
    // and writes a default SLMRUN archive.
    let fail_arc = dir.join("fail.slimerun");
    let fail_out = Command::new(slime_bin())
        .args([
            "run",
            eff_fail.to_str().expect("utf8"),
            "--record-out",
            fail_arc.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run eff_fail");
    assert!(
        fail_out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&fail_out.stdout),
        String::from_utf8_lossy(&fail_out.stderr)
    );
    assert!(fail_arc.is_file(), "expected failed effectful main to emit .slimerun");
    assert!(fail_arc.metadata().expect("stat").len() > 0);

    // Same failing effectful main() with --no-record emits zero files.
    let optout_arc = dir.join("optout.slimerun");
    let optout_out = Command::new(slime_bin())
        .args([
            "run",
            eff_fail.to_str().expect("utf8"),
            "--no-record",
            "--record-out",
            optout_arc.to_str().expect("utf8"),
            "--json",
        ])
        .output()
        .expect("run eff_fail --no-record");
    assert!(optout_out.status.success());
    assert!(!optout_arc.exists(), "--no-record must emit zero recording files");

    // Trapping effectful main() records a crash .slimerun instead of E_INCONCLUSIVE_UNSUPPORTED_EFFECT.
    let trap_arc = dir.join("trap.slimerun");
    let trap_out = Command::new(slime_bin())
        .args([
            "run",
            eff_trap.to_str().expect("utf8"),
            "--record-out",
            trap_arc.to_str().expect("utf8"),
        ])
        .output()
        .expect("run eff_trap");
    assert!(!trap_out.status.success(), "div-by-zero must trap");
    let trap_err = String::from_utf8_lossy(&trap_out.stderr);
    assert!(
        !trap_err.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT"),
        "unexpected service ABI error on default main() trap: {trap_err}"
    );
    assert!(trap_arc.is_file(), "expected trapping effectful main to emit .slimerun: {trap_err}");

    let _ = fs::remove_dir_all(&dir);
}
