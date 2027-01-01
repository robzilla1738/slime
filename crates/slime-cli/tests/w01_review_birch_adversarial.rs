//! Blind adversarial review tests for PR #509 (W01 native `SLMMCRR1` MCR wiring).
//! Tests:
//! - Default build captures worker events. `--no-record` erases MCR and ignores `SLIME_MCR_OUT`.
//! - `--record-runtime` with `SLIME_MCR_OUT` unset, unwritable dir, `SLIME_MCR_CAP=0|abc|-5|1`
//!   fails closed cleanly with zero partial/truncated files left on disk.
//! - Multi-worker channel/task contention recorded via `slime run --backend native --record all`
//!   decodes via `decode_native_mcr_raw` with non-empty sync events across 1 and 4 workers.
//! - `--record failed` removes recording on passing runs and preserves it on failing runs.

#[path = "support/recording.rs"]
mod recording;

use slime_replay::multicore::native::decode_native_mcr_raw;
use slime_replay::multicore::{CoverageState, MulticoreHeader, RunOutcome, SLMMCR01_VERSION};
use slime_replay::slimerun::ReplayFidelity;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime-w01-review-birch-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

const MULTI_TASK_SRC: &str = r#"
pub fn main() -> i32 {
    let ch: Chan<i64> = Chan.bounded(8usize)
    let total = AtomicU64.new(0u64)
    tasks(max: 4u32) {
        spawn { let _ = ch.send(11i64) }
        spawn { let _ = ch.send(21i64) }
        spawn { let _ = ch.send(31i64) }
        spawn { let _ = ch.send(41i64) }
    }
    for _ in 0usize..4usize {
        match ch.recv() {
            Some(v) => { let _ = total.fetch_add(v.to_u64()) },
            None => {},
        }
    }
    if total.load() == 104u64 { 0i32 } else { 1i32 }
}
"#;

const FAILING_TASK_SRC: &str = r#"
pub fn main() -> i32 {
    let ch: Chan<i64> = Chan.bounded(2usize)
    tasks(max: 2u32) {
        spawn { let _ = ch.send(7i64) }
    }
    match ch.recv() {
        Some(v) => { assert v == 99i64 },
        None => { assert false },
    }
    0i32
}
"#;

fn ok_outcome() -> RunOutcome {
    RunOutcome {
        outputs: Vec::new(),
        stdout: Vec::new(),
        trap: None,
        state_hash: RunOutcome::compute_state_hash(&[], &[], None),
    }
}

fn test_header() -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [1; 32],
        iface_sha256: [2; 32],
        target_triple: "arm64-apple-darwin".to_owned(),
        seed: 0,
        recorded_cores: 1,
        fidelity: ReplayFidelity::Exact,
        coverage: CoverageState::Complete,
    }
}

#[test]
fn plain_build_has_no_mcr_symbols_and_ignores_env() {
    let dir = temp_dir("plain");
    let src = dir.join("prog.slime");
    let out_dir = dir.join("out");
    let mcr_path = dir.join("should_not_exist.slmmcrr");
    fs::write(&src, MULTI_TASK_SRC).expect("write src");

    let build = slime()
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--release",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build default");
    assert!(
        build.status.success(),
        "default build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });

    let capture = dir.join("default.slmmcrr");
    let run = Command::new(&bin)
        .env("SLIME_MCR_OUT", &capture)
        .output()
        .expect("run default bin");
    assert!(run.status.success(), "default run failed: {run:?}");
    let bytes = fs::read(&capture).expect("read default MCR");
    let archive = decode_native_mcr_raw(&bytes, test_header(), ok_outcome())
        .expect("decode default SLMMCRR1");
    assert!(archive.core_streams.iter().any(|c| !c.events.is_empty()));

    let bin = recording::build_without_recorder(&src, &bin);
    if cfg!(unix) {
        let nm = Command::new("nm").arg(&bin).output().expect("run nm");
        assert!(nm.status.success(), "nm failed: {nm:?}");
        let syms = String::from_utf8_lossy(&nm.stdout);
        recording::assert_no_recorder_symbols(&syms);
    }

    let run = Command::new(&bin)
        .env("SLIME_MCR_OUT", &mcr_path)
        .output()
        .expect("run plain bin");
    assert!(run.status.success(), "plain run failed: {run:?}");
    assert!(!mcr_path.exists(), "plain build must ignore SLIME_MCR_OUT");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recorded_build_fails_closed_on_bad_env_and_cap_without_partial_files() {
    let dir = temp_dir("errors");
    let src = dir.join("prog.slime");
    let out_dir = dir.join("out");
    fs::write(&src, MULTI_TASK_SRC).expect("write src");

    let build = slime()
        .args([
            "build",
            src.to_str().expect("utf8"),
            "--target",
            "native",
            "--record-runtime",
            "--out",
            out_dir.to_str().expect("utf8"),
        ])
        .output()
        .expect("build recorded");
    assert!(
        build.status.success(),
        "recorded build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = out_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });

    // Unset SLIME_MCR_OUT succeeds cleanly with zero side effects.
    let unset = Command::new(&bin)
        .env_remove("SLIME_MCR_OUT")
        .env_remove("SLIME_MCR_CAP")
        .output()
        .expect("run unset");
    assert!(unset.status.success(), "unset run failed: {unset:?}");

    // Bad SLIME_MCR_CAP values must disable recording cleanly (stderr diagnostic + no file left behind).
    for bad_cap in ["0", "abc", "-5", "18446744073709551616"] {
        let p = dir.join(format!("bad_{bad_cap}.slmmcrr"));
        let res = Command::new(&bin)
            .env("SLIME_MCR_OUT", &p)
            .env("SLIME_MCR_CAP", bad_cap)
            .output()
            .expect("run bad cap");
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(
            !res.status.success() || stderr.contains("invalid SLIME_MCR_CAP"),
            "expected error/stderr for SLIME_MCR_CAP={bad_cap}: {res:?}"
        );
        assert!(!p.exists(), "bad cap {bad_cap} left file behind");
    }

    // Via `slime run --record all --record-out`, invalid SLIME_MCR_CAP=0 must fail closed (non-zero).
    let cli_bad = dir.join("cli_bad.slmmcrr");
    let cli_res = slime()
        .args([
            "run",
            src.to_str().expect("utf8"),
            "--backend",
            "native",
            "--record",
            "all",
            "--record-out",
            cli_bad.to_str().expect("utf8"),
        ])
        .env("SLIME_MCR_CAP", "0")
        .output()
        .expect("run cli bad cap");
    assert!(!cli_res.status.success(), "slime run must fail when CAP=0 omits file");
    assert!(!cli_bad.exists(), "slime run CAP=0 left file behind");

    // Unwritable / nonexistent parent directory must fail cleanly without crashing (no SIGSEGV) or partial file.
    let missing_parent = dir.join("does_not_exist").join("nested").join("out.slmmcrr");
    let bad_dir = Command::new(&bin)
        .env("SLIME_MCR_OUT", &missing_parent)
        .output()
        .expect("run bad dir");
    let bad_stderr = String::from_utf8_lossy(&bad_dir.stderr);
    assert!(
        !bad_dir.status.success() || bad_stderr.contains("mcr open failed"),
        "expected error/stderr for missing parent dir: {bad_dir:?}"
    );
    assert!(bad_dir.status.code().is_some(), "process crashed with signal: {bad_dir:?}");
    assert!(!missing_parent.exists(), "missing parent must not create file");

    // Tiny cap (1 event) triggers overflow: decode_native_mcr_raw must mark Dropped coverage.
    let overflow_path = dir.join("overflow.slmmcrr");
    let ovf = Command::new(&bin)
        .env("SLIME_MCR_OUT", &overflow_path)
        .env("SLIME_MCR_CAP", "1")
        .output()
        .expect("run cap=1");
    if ovf.status.success() && overflow_path.exists() {
        let raw = fs::read(&overflow_path).expect("read overflow");
        let arch = decode_native_mcr_raw(&raw, test_header(), ok_outcome())
            .expect("decode overflow");
        assert!(
            matches!(arch.header.coverage, CoverageState::Dropped { .. }),
            "cap=1 overflow MUST report Dropped coverage, got {:?}",
            arch.header.coverage
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_worker_record_all_and_record_failed_semantics() {
    let dir = temp_dir("modes");
    let ok_src = dir.join("ok.slime");
    let fail_src = dir.join("fail.slime");
    fs::write(&ok_src, MULTI_TASK_SRC).expect("write ok");
    fs::write(&fail_src, FAILING_TASK_SRC).expect("write fail");

    for workers in ["1", "4"] {
        let out_path = dir.join(format!("run_w{workers}.slmmcrr"));
        let res = slime()
            .args([
                "run",
                ok_src.to_str().expect("utf8"),
                "--backend",
                "native",
                "--record",
                "all",
                "--record-out",
                out_path.to_str().expect("utf8"),
            ])
            .env("SLIME_TASK_WORKERS", workers)
            .output()
            .expect("run record all");
        assert!(
            res.status.success(),
            "workers={workers} failed:\n{}\n{}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
        let bytes = fs::read(&out_path).expect("read slmmcrr");
        let arch = decode_native_mcr_raw(&bytes, test_header(), ok_outcome())
            .expect("decode SLMMCRR1");
        let total_events: usize = arch.core_streams.iter().map(|c| c.events.len()).sum();
        assert!(
            total_events > 0,
            "expected non-empty sync events for workers={workers}"
        );
    }

    // `--record failed` cleans up passing runs.
    let pass_failed_path = dir.join("pass_failed.slmmcrr");
    let pf = slime()
        .args([
            "run",
            ok_src.to_str().expect("utf8"),
            "--backend",
            "native",
            "--record",
            "failed",
            "--record-out",
            pass_failed_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run pass under record failed");
    assert!(pf.status.success(), "{pf:?}");
    assert!(
        !pass_failed_path.exists(),
        "--record failed must remove recording after passing run"
    );

    // `--record failed` preserves valid recording on failing runs.
    let fail_rec_path = dir.join("fail_kept.slmmcrr");
    let ff = slime()
        .args([
            "run",
            fail_src.to_str().expect("utf8"),
            "--backend",
            "native",
            "--record",
            "failed",
            "--record-out",
            fail_rec_path.to_str().expect("utf8"),
        ])
        .output()
        .expect("run fail under record failed");
    assert!(!ff.status.success(), "expected failing exit code");
    let ff_err = String::from_utf8_lossy(&ff.stderr);
    assert!(
        ff_err.contains("AssertFailed") || ff_err.contains("assert"),
        "expected runtime assertion trap, got:\n{ff_err}"
    );
    assert!(
        fail_rec_path.exists(),
        "--record failed must preserve recording on failure (stderr: {ff_err})"
    );
    let bytes = fs::read(&fail_rec_path).expect("read fail recording");
    assert!(bytes.starts_with(b"SLMMCRR1"), "unexpected header magic");
    let fail_arch = decode_native_mcr_raw(
        &bytes,
        test_header(),
        RunOutcome {
            outputs: Vec::new(),
            stdout: ff.stdout.clone(),
            trap: None,
            state_hash: RunOutcome::compute_state_hash(&[], &ff.stdout, None),
        },
    )
    .expect("decode failed SLMMCRR1");
    assert!(
        fail_arch.core_streams.iter().any(|c| !c.events.is_empty()),
        "expected non-empty sync events in trapped recording"
    );

    let _ = fs::remove_dir_all(&dir);
}
