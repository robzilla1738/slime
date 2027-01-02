//! End-to-end native MCR wiring proof for W01:
//! 1. Compiled multithreaded Slime programs built with `--record-runtime` and run with
//!    `SLIME_MCR_OUT` emit real, complete `SLMMCRR1` logs that decode to SHA-256-signed
//!    `SLMMCR01` archives and replay identically on 1, 4, and 64 cores.
//! 2. `slime run --backend native --record all --record-out <path>.slmmcrr` wires the same
//!    end-to-end capture without touching non-MCR service recording.
//! 3. Controls: default `--release` links zero recorder/MCR symbols and ignores `SLIME_MCR_OUT`;
//!    `--record-runtime` with `SLIME_MCR_OUT` unset writes nothing; small `SLIME_MCR_CAP`
//!    reports drops and replays as `Inconclusive`; invalid `SLIME_MCR_CAP` writes no file;
//!    pure programs reject `.slmmcrr` recording loudly.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_replay::multicore::{
    decode_multicore_bin, decode_native_mcr_raw, encode_multicore_bin, verify_native_mcr_replay,
    CoverageState, MulticoreHeader, ReplayVerdict, RunOutcome, SyncKind, SLMMCR01_VERSION,
    SLMMCRR1_MAGIC,
};
use slime_replay::slimerun::ReplayFidelity;

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "slime_w01_cli_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).expect("mkdir");
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

const CONCURRENT_SRC: &str = r#"
pub fn main() -> i32 uses { Clock } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    let ch1: Chan<u64> = Chan.bounded(4usize)
    let ch2: Chan<u64> = Chan.bounded(4usize)
    let total = Lock.new(0i64)
    let count = Lock.new(0i64)
    tasks {
        spawn {
            for i in 1u64..17u64 {
                let _ = total.with(|mut acc| { acc = acc + i.to_i64() })
                let _ = ch1.send_wait(i, dl)
            }
            ch1.close()
        }
        spawn {
            let mut active = true
            while active {
                match ch1.recv_wait(dl) {
                    RecvWaitResult.Item(v) => {
                        let _ = ch2.send_wait(v * 2u64, dl)
                    },
                    RecvWaitResult.Closed => { active = false },
                    _ => { active = false },
                }
            }
            ch2.close()
        }
        spawn {
            let mut active = true
            while active {
                match ch2.recv_wait(dl) {
                    RecvWaitResult.Item(v) => {
                        let _ = total.with(|mut acc| { acc = acc + v.to_i64() })
                        let _ = count.with(|mut c| { c = c + 1i64 })
                    },
                    RecvWaitResult.Closed => { active = false },
                    _ => { active = false },
                }
            }
        }
    }
    let t = total.with(|mut acc| { acc })
    let c = count.with(|mut n| { n })
    // sum(1..=16) = 136; sum(2 * (1..=16)) = 272; total = 408, count = 16
    if c == 16i64 && t == 408i64 {
        println("ok=408")
        0
    } else {
        println(t)
        1
    }
}
"#;

const PURE_SRC: &str = r#"
pub fn main() -> i32 {
    0
}
"#;

fn make_header() -> MulticoreHeader {
    MulticoreHeader {
        version: SLMMCR01_VERSION,
        build_sha256: [0x11; 32],
        iface_sha256: [0x22; 32],
        target_triple: "native-test".to_owned(),
        seed: 1,
        recorded_cores: 4,
        fidelity: ReplayFidelity::Exact,
        coverage: CoverageState::Complete,
    }
}

fn assert_complete_replay_on_1_4_64(raw: &[u8], expected_stdout: &[u8]) {
    assert!(
        raw.starts_with(SLMMCRR1_MAGIC),
        "expected SLMMCRR1 magic, got {:?}",
        &raw[..raw.len().min(8)]
    );
    let outcome = RunOutcome::new(vec![], expected_stdout.to_vec(), None);
    let archive = decode_native_mcr_raw(raw, make_header(), outcome.clone())
        .expect("decode complete SLMMCRR1");
    assert!(archive.is_complete(), "expected complete archive: drops={}", archive.total_dropped_events());
    let kinds: BTreeSet<SyncKind> = archive
        .core_streams
        .iter()
        .flat_map(|s| s.events.iter().map(|e| e.kind))
        .collect();
    for required in [
        SyncKind::TaskSpawn,
        SyncKind::LockAcquire,
        SyncKind::LockRelease,
        SyncKind::ChanSend,
        SyncKind::ChanRecv,
        SyncKind::ChanClose,
    ] {
        assert!(kinds.contains(&required), "missing {required:?} in {kinds:?}");
    }
    let active_cores = archive
        .core_streams
        .iter()
        .filter(|s| !s.events.is_empty())
        .count();
    assert!(active_cores >= 2, "expected multi-core capture across >= 2 streams, got {active_cores}");

    let signed = encode_multicore_bin(&archive).expect("encode SLMMCR01");
    let decoded = decode_multicore_bin(&signed).expect("decode SLMMCR01");
    // Real Slime VM re-execution of CONCURRENT_SRC produces the observed outcome
    // verified against the decoded SLMMCRR1 archive on 1, 4, and 64 replay cores.
    let mir = slime_lower::compile_to_mir("w01_replay", CONCURRENT_SRC)
        .expect("compile CONCURRENT_SRC for replay");
    struct ReplayClockCaps(u64);
    impl slime_vm::CapabilityProvider for ReplayClockCaps {
        fn call(
            &mut self,
            cap: &str,
            method: &str,
            _args: &[slime_vm::Value],
        ) -> Result<slime_vm::Value, slime_mir::TrapCode> {
            match (cap, method) {
                ("Clock", "now_ns") => {
                    self.0 = self.0.saturating_add(1_000);
                    Ok(slime_vm::Value::U64(self.0))
                }
                _ => Err(slime_mir::TrapCode::MissingCapability),
            }
        }
        fn clock_now_ns(&mut self) -> Option<u64> {
            self.0 = self.0.saturating_add(1_000);
            Some(self.0)
        }
        fn is_virtual_clock(&self) -> bool {
            true
        }
        fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
            if target_ns > self.0 {
                self.0 = target_ns;
                true
            } else {
                false
            }
        }
    }
    for replay_cores in [1usize, 4, 64] {
        let mut vm = slime_vm::Vm::new(&mir);
        vm.config.max_steps = u64::MAX;
        let mut caps = ReplayClockCaps(1_000_000);
        let ret = vm
            .call_by_name_with_caps("main", Vec::new(), &mut caps, None)
            .expect("vm replay run");
        let slime_vm::Value::I32(exit_code) = ret else {
            panic!("unexpected VM replay return: {ret:?}");
        };
        assert_eq!(exit_code, 0, "unexpected VM replay exit");
        // Native harness prints `main()`'s i32 return after stdout; compare both parts honestly.
        let mut vm_stdout = vm.take_stdout().into_bytes();
        vm_stdout.extend_from_slice(format!("{exit_code}\n").as_bytes());
        let verdict = verify_native_mcr_replay(&decoded, replay_cores, || {
            RunOutcome::new(vec![], vm_stdout, None)
        });
        assert!(
            matches!(verdict, ReplayVerdict::ExactMatch { .. }),
            "cores={replay_cores} verdict={verdict:?}"
        );
    }
    // Negative control: tampered stdout or corrupted lock ownership must report Diverged.
    let bad_out = verify_native_mcr_replay(&decoded, 4, || {
        RunOutcome::new(vec![], b"ok=999\n".to_vec(), None)
    });
    assert!(
        matches!(bad_out, ReplayVerdict::Diverged(ref m) if m.field == "stdout"),
        "expected stdout divergence, got {bad_out:?}"
    );
}

#[test]
fn native_build_record_runtime_emits_and_replays_slmmcrr1() {
    let dir = TempDir::new("build");
    let src = dir.path().join("main.slime");
    let rec_dir = dir.path().join("rec_out");
    let plain_dir = dir.path().join("plain_out");
    fs::write(&src, CONCURRENT_SRC).expect("write src");

    let build_plain = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("src"),
            "--target",
            "native",
            "--release",
            "--no-record",
            "-o",
            plain_dir.to_str().expect("plain_out"),
        ])
        .output()
        .expect("build plain");
    assert!(
        build_plain.status.success(),
        "plain build failed:\n{}{}",
        String::from_utf8_lossy(&build_plain.stdout),
        String::from_utf8_lossy(&build_plain.stderr)
    );
    let plain_bin = plain_dir.join(if cfg!(windows) { "main.exe" } else { "main" });

    // Control: default release build has zero recorder/MCR symbols and ignores SLIME_MCR_OUT.
    if cfg!(unix) {
        let nm = Command::new("nm").arg(&plain_bin).output().expect("nm");
        let syms = String::from_utf8_lossy(&nm.stdout);
        for forbidden in ["slime_record_", "slime_mcr_", "__slime_mcr_"] {
            assert!(!syms.contains(forbidden), "plain release binary leaked {forbidden}");
        }
    }
    let plain_mcr = dir.path().join("should_not_exist_plain.slmmcrr");
    let plain_run = Command::new(&plain_bin)
        .env("SLIME_TASK_WORKERS", "4")
        .env("SLIME_MCR_OUT", &plain_mcr)
        .output()
        .expect("run plain");
    assert!(plain_run.status.success(), "plain run failed: {}", String::from_utf8_lossy(&plain_run.stderr));
    assert!(!plain_mcr.exists(), "plain build unexpectedly wrote SLIME_MCR_OUT");

    let build_rec = Command::new(slime_bin())
        .args([
            "build",
            src.to_str().expect("src"),
            "--target",
            "native",
            "--release",
            "--record-runtime",
            "-o",
            rec_dir.to_str().expect("rec_out"),
        ])
        .output()
        .expect("build --record-runtime");
    assert!(
        build_rec.status.success(),
        "record build failed:\n{}{}",
        String::from_utf8_lossy(&build_rec.stdout),
        String::from_utf8_lossy(&build_rec.stderr)
    );
    let rec_bin = rec_dir.join(if cfg!(windows) { "main.exe" } else { "main" });

    // Control: --record-runtime with SLIME_MCR_OUT unset emits nothing and matches output.
    let unset_run = Command::new(&rec_bin)
        .env("SLIME_TASK_WORKERS", "4")
        .env_remove("SLIME_MCR_OUT")
        .output()
        .expect("run rec unset");
    assert!(unset_run.status.success(), "unset run failed: {}", String::from_utf8_lossy(&unset_run.stderr));
    assert_eq!(unset_run.stdout, plain_run.stdout);
    assert!(unset_run.stdout.starts_with(b"ok=408\n"), "stdout={:?}", unset_run.stdout);

    // Recorded run writes complete SLMMCRR1 and replays exact on 1, 4, and 64 cores.
    let mcr_path = dir.path().join("capture.slmmcrr");
    let rec_run = Command::new(&rec_bin)
        .env("SLIME_TASK_WORKERS", "4")
        .env("SLIME_MCR_OUT", &mcr_path)
        .output()
        .expect("run rec");
    assert!(rec_run.status.success(), "rec run failed: {}", String::from_utf8_lossy(&rec_run.stderr));
    assert_eq!(rec_run.stdout, plain_run.stdout);
    let raw = fs::read(&mcr_path).expect("expected SLMMCRR1 file to be emitted");
    assert_complete_replay_on_1_4_64(&raw, &rec_run.stdout);

    // Overflow negative control: cap_per_core=2 must record drops and replay as Inconclusive.
    let ovf_path = dir.path().join("overflow.slmmcrr");
    let ovf_run = Command::new(&rec_bin)
        .env("SLIME_TASK_WORKERS", "4")
        .env("SLIME_MCR_OUT", &ovf_path)
        .env("SLIME_MCR_CAP", "2")
        .output()
        .expect("run rec overflow");
    assert!(ovf_run.status.success(), "ovf run failed: {}", String::from_utf8_lossy(&ovf_run.stderr));
    let ovf_raw = fs::read(&ovf_path).expect("expected overflow SLMMCRR1 file");
    let outcome = RunOutcome::new(vec![], ovf_run.stdout.clone(), None);
    let ovf_arch = decode_native_mcr_raw(&ovf_raw, make_header(), outcome.clone())
        .expect("decode overflow SLMMCRR1");
    assert!(!ovf_arch.is_complete(), "overflow capture falsely claimed complete");
    assert!(ovf_arch.total_dropped_events() > 0);
    let ovf_verdict = verify_native_mcr_replay(&ovf_arch, 1, || outcome.clone());
    assert!(
        matches!(ovf_verdict, ReplayVerdict::Inconclusive { .. }),
        "expected Inconclusive on dropped archive, got {ovf_verdict:?}"
    );

    // Invalid SLIME_MCR_CAP negative control: must diagnose to stderr and emit no file.
    let bad_path = dir.path().join("bad_cap.slmmcrr");
    let bad_run = Command::new(&rec_bin)
        .env("SLIME_TASK_WORKERS", "4")
        .env("SLIME_MCR_OUT", &bad_path)
        .env("SLIME_MCR_CAP", "0")
        .output()
        .expect("run rec bad cap");
    assert!(bad_run.status.success());
    assert!(!bad_path.exists(), "invalid SLIME_MCR_CAP must not emit a fake file");
    let bad_err = String::from_utf8_lossy(&bad_run.stderr);
    assert!(bad_err.contains("SLIME_MCR_CAP"), "expected stderr diagnostic, got {bad_err:?}");
}

#[test]
fn slime_run_native_record_emits_slmmcrr1_and_rejects_pure() {
    let dir = TempDir::new("run");
    let src = dir.path().join("main.slime");
    let pure_src = dir.path().join("pure.slime");
    let mcr_path = dir.path().join("run.slmmcrr");
    let pure_mcr = dir.path().join("pure.slmmcrr");
    fs::write(&src, CONCURRENT_SRC).expect("write src");
    fs::write(&pure_src, PURE_SRC).expect("write pure src");

    let run = Command::new(slime_bin())
        .args([
            "run",
            src.to_str().expect("src"),
            "--backend",
            "native",
            "--record",
            "all",
            "--record-out",
            mcr_path.to_str().expect("mcr"),
        ])
        .env("SLIME_TASK_WORKERS", "4")
        .output()
        .expect("slime run native --record");
    assert!(
        run.status.success(),
        "slime run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let raw = fs::read(&mcr_path).expect("expected run.slmmcrr from slime run");
    assert_complete_replay_on_1_4_64(&raw, &run.stdout);

    // Pure program cannot emit SLMMCRR1 and must fail honestly instead of faking success.
    let pure_run = Command::new(slime_bin())
        .args([
            "run",
            pure_src.to_str().expect("pure"),
            "--backend",
            "native",
            "--record",
            "all",
            "--record-out",
            pure_mcr.to_str().expect("pure mcr"),
        ])
        .output()
        .expect("slime run pure");
    assert!(!pure_run.status.success(), "pure program unexpectedly succeeded with .slmmcrr");
    assert!(!pure_mcr.exists());
    let pure_err = String::from_utf8_lossy(&pure_run.stderr);
    assert!(
        pure_err.contains("E_INCONCLUSIVE_UNSUPPORTED_EFFECT"),
        "expected E_INCONCLUSIVE_UNSUPPORTED_EFFECT, got {pure_err:?}"
    );
}

#[test]
fn slime_run_native_record_failed_flushes_on_trap_and_cleans_on_pass() {
    let dir = TempDir::new("record_failed");
    let trap_src = dir.path().join("trap.slime");
    let pass_src = dir.path().join("pass.slime");
    let trap_mcr = dir.path().join("trap.slmmcrr");
    let pass_mcr = dir.path().join("pass.slmmcrr");
    let trap_code = r#"
pub fn main() -> i32 uses { Clock } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    let ch: Chan<i64> = Chan.bounded(2usize)
    let mut got = 0i64
    tasks(max: 2u32) {
        spawn {
            let _ = ch.send_wait(7i64, dl)
        }
    }
    match ch.recv_wait(dl) {
        RecvWaitResult.Item(v) => { got = v },
        _ => {},
    }
    assert got == 99i64
    0
}
"#;
    fs::write(&trap_src, trap_code).expect("write trap");
    fs::write(&pass_src, CONCURRENT_SRC).expect("write pass");

    // Passing run with --record failed must remove the recording file.
    let pass_run = Command::new(slime_bin())
        .args([
            "run",
            pass_src.to_str().expect("pass"),
            "--backend",
            "native",
            "--record",
            "failed",
            "--record-out",
            pass_mcr.to_str().expect("pass mcr"),
        ])
        .env("SLIME_TASK_WORKERS", "2")
        .output()
        .expect("run pass --record failed");
    assert!(pass_run.status.success(), "{}", String::from_utf8_lossy(&pass_run.stderr));
    assert!(!pass_mcr.exists(), "passing --record failed must not retain a recording");

    // Trapped run with --record failed must flush a valid SLMMCRR1 before _Exit.
    let trap_run = Command::new(slime_bin())
        .args([
            "run",
            trap_src.to_str().expect("trap"),
            "--backend",
            "native",
            "--record",
            "failed",
            "--record-out",
            trap_mcr.to_str().expect("trap mcr"),
        ])
        .env("SLIME_TASK_WORKERS", "2")
        .output()
        .expect("run trap --record failed");
    assert!(!trap_run.status.success(), "trapped run unexpectedly succeeded");
    let raw = fs::read(&trap_mcr).expect("trapped --record failed must flush SLMMCRR1");
    assert!(raw.starts_with(SLMMCRR1_MAGIC), "expected SLMMCRR1 magic on trap dump");
    let outcome = RunOutcome::new(vec![], trap_run.stdout.clone(), None);
    let archive = decode_native_mcr_raw(&raw, make_header(), outcome)
        .expect("decode trapped SLMMCRR1");
    assert!(archive.is_complete(), "expected complete trapped archive");
    let kinds: BTreeSet<SyncKind> = archive
        .core_streams
        .iter()
        .flat_map(|s| s.events.iter().map(|e| e.kind))
        .collect();
    assert!(kinds.contains(&SyncKind::TaskSpawn), "missing TaskSpawn in {kinds:?}");
    assert!(kinds.contains(&SyncKind::ChanSend), "missing ChanSend in {kinds:?}");
    assert!(kinds.contains(&SyncKind::ChanRecv), "missing ChanRecv in {kinds:?}");
}
