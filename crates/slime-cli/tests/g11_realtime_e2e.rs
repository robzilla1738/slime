//! G11 end-to-end CLI tests verifying `@realtime`, generic helper hidden locks,
//! transitive blocking/recursion/foreign rejection on audio targets, and clean
//! builds for valid `@realtime` DSP cartridges.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_g11_e2e_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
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

#[test]
fn realtime_rejects_hidden_lock_in_generic_helper() {
    let tmp = TempDir::new("generic_lock");
    let src = tmp.0.join("hidden_lock.slime");
    fs::write(
        &src,
        r#"
fn generic_helper<T>(x: T, lk: Lock<i32>) -> T {
    let _ = lk.with(|mut v| {
        v = v + 1
        0i64
    })
    x
}

@realtime
pub fn audio_cb(x: f32, lk: Lock<i32>) -> f32 {
    generic_helper(x, lk)
}
"#,
    )
    .expect("write");

    let out = Command::new(slime_bin())
        .args(["check"])
        .arg(&src)
        .output()
        .expect("run slime check");
    assert!(
        !out.status.success(),
        "slime check unexpectedly accepted @realtime calling generic helper with hidden Lock:\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E_BLOCKING_IN_REAL_TIME") && stderr.contains("generic_helper"),
        "expected E_BLOCKING_IN_REAL_TIME naming generic_helper (not a syntax/type error), got:\n{stderr}"
    );
}

#[test]
fn audio_targets_reject_recursion_lock_park_io_print_and_foreign_waits() {
    let tmp = TempDir::new("audio_neg");
    let cases: &[(&str, &str, &str)] = &[
        (
            "recursion",
            "E_RECURSION_IN_REAL_TIME",
            r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

@no_alloc
fn rec_step(n: i32) -> f32 {
    if n <= 0 { 0.0 } else { rec_step(n - 1) + 0.1 }
}

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let v = rec_step(2) * params.gain
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#,
        ),
        (
            "lock_helper",
            "LockNew",
            r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn touch_lock<T>(x: T) -> T {
    let lk: Lock<i32> = Lock.new(0i32)
    let _ = lk.with(|mut v| {
        v = v + 1
        0i64
    })
    x
}

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let v = touch_lock(params.gain)
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#,
        ),
        (
            "chan_recv",
            "ChanNew",
            r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn wait_msg() -> f32 {
    let ch: Chan<i32> = Chan.bounded(1usize)
    match ch.recv() {
        Some(v) => v.to_f32(),
        None => 0.0,
    }
}

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let v = wait_msg() * params.gain
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#,
        ),
        (
            "fs_io",
            "E_INDIRECT_IN_NO_ALLOC",
            r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn check_file() -> f32 uses { Fs } {
    match Fs.exists("/tmp/nope") {
        Ok(true) => 1.0,
        _ => 0.0,
    }
}

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) uses { Fs } {
    let _sr = sr
    let v = check_file() * params.gain
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#,
        ),
        (
            "println_io",
            "println",
            r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn log_sample(v: f32) uses { Console } {
    let _ = v
    println("tick")
}

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) uses { Console } {
    let _sr = sr
    log_sample(params.gain)
    state.acc = params.gain
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = params.gain
        right[0usize] = params.gain
    }
}
"#,
        ),
        (
            "foreign_wait",
            "foreign call",
            r#"
@!trusted
extern "c" {
    fn usleep(usec: u32) -> i32
}

@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let _ = usleep(10u32)
    state.acc = params.gain
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = params.gain
        right[0usize] = params.gain
    }
}
"#,
        ),
    ];

    for (name, expected_diag, code) in cases {
        let path = tmp.0.join(format!("{name}.slime"));
        fs::write(&path, code).expect("write fixture");
        for target in ["clap", "web-worklet"] {
            let out_dir = tmp.0.join(format!("out_{name}_{target}"));
            let out = Command::new(slime_bin())
                .args(["build"])
                .arg(&path)
                .args(["--lib", "--target", target, "--release", "--out"])
                .arg(&out_dir)
                .output()
                .expect("run slime build");
            assert!(
                !out.status.success(),
                "{name} on {target} unexpectedly succeeded!\nstdout:{}\nstderr:{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("process") && stderr.contains(expected_diag),
                "{name} on {target}: expected `{expected_diag}` in diagnostic, got:\n{stderr}"
            );
        }
    }
}

#[test]
fn valid_realtime_attr_dsp_builds_clap_and_worklet() {
    let tmp = TempDir::new("rt_ok");
    let src = tmp.0.join("rt_gain.slime");
    fs::write(
        &src,
        r#"
@copy
pub struct DspState { pub last: f32 }
@copy
pub struct DspParams { pub gain: f32 }

@realtime
@export("dsp_init")
pub fn dsp_init(sample_rate: f32) -> DspState {
    let _sr = sample_rate
    DspState { last: 0.0 }
}

@realtime
@export("dsp_process")
pub fn dsp_process(mut state: DspState, params: DspParams, sample_rate: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sample_rate
    let n = if left.len() < right.len() { left.len() } else { right.len() }
    for i in 0usize..n {
        let s = params.gain * 0.25
        left[i] = s
        right[i] = s
        state.last = s
    }
}
"#,
    )
    .expect("write");

    for target in ["web-worklet", "clap"] {
        let out_dir = tmp.0.join(format!("ok_{target}"));
        let out = Command::new(slime_bin())
            .args(["build"])
            .arg(&src)
            .args(["--lib", "--target", target, "--release", "--out"])
            .arg(&out_dir)
            .output()
            .expect("run slime build");
        assert!(
            out.status.success(),
            "valid @realtime DSP failed on {target}:\nstdout:{}\nstderr:{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn generic_sharing_does_not_fold_worker_blocking_into_pure_helper() {
    let tmp = TempDir::new("share_blk");
    let src = tmp.0.join("share_blk.slime");
    fs::write(
        &src,
        r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn pure_id<T>(x: T) -> T { x }

@worker_blocking
fn blk_id<T>(x: T) -> T { x }

@no_alloc
@export("dsp_process")
pub fn process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let a = pure_id(params.gain)
    let b = blk_id(a)
    state.acc = b
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = b
        right[0usize] = b
    }
}
"#,
    )
    .expect("write");

    let out_dir = tmp.0.join("out_clap");
    let out = Command::new(slime_bin())
        .args(["build"])
        .arg(&src)
        .args(["--lib", "--target", "clap", "--release", "--out"])
        .arg(&out_dir)
        .output()
        .expect("run slime build");
    assert!(
        !out.status.success(),
        "generic_sharing stripped @worker_blocking from blk_id:\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E_BLOCKING_IN_REAL_TIME") && stderr.contains("blk_id"),
        "expected E_BLOCKING_IN_REAL_TIME naming blk_id, got:\n{stderr}"
    );
}
