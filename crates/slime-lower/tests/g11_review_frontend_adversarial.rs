//! Independent blind adversarial frontend-to-MIR tests for G11 real-time enforcement.

use slime_check::check_module;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_lower::{lower_to_mir_with_sharing, BuildProfile};
use slime_mir::no_alloc::{check_real_time_roots, classify_function_execution, ExecutionClass};
use slime_mir::verify_all;
use slime_syntax::parse;

fn compile_and_verify(src: &str, share_generics: bool) -> Result<slime_mir::Module, Vec<String>> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return Err(parsed
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[parse:{:?}] {}", d.code, d.message))
            .collect());
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return Err(hir
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[hir:{:?}] {}", d.code, d.message))
            .collect());
    }
    let check = check_module(&hir);
    if check.diagnostics.has_errors() {
        return Err(check
            .diagnostics
            .as_slice()
            .iter()
            .map(|d| format!("[check:{:?}] {}", d.code, d.message))
            .collect());
    }
    let (mut mir, _, _) =
        lower_to_mir_with_sharing("g11_review", &hir, &check, BuildProfile::Dev, share_generics)
            .map_err(|ds| {
                ds.into_iter()
                    .map(|d| format!("[lower:{:?}] {}", d.code, d.message))
                    .collect::<Vec<_>>()
            })?;
    if let Err(ds) = verify_all(&mut mir) {
        return Err(ds
            .into_iter()
            .map(|d| format!("[mir:{}] {}", d.code, d.message))
            .collect());
    }
    Ok(mir)
}

#[test]
fn blind_realtime_valid_generic_helper_control_passes() {
    let src = r#"
fn id_generic<T>(x: T) -> T {
    x
}

@realtime
fn audio_cb(sample: f32) -> f32 {
    id_generic(sample) * 0.5
}
"#;
    let mir = compile_and_verify(src, true).expect("pure generic helper in @realtime must pass");
    let cb = mir.func_by_name("audio_cb").expect("audio_cb");
    assert!(cb.is_real_time);
    assert!(cb.is_no_alloc);
    check_real_time_roots(&mir, &[cb.id]).expect("check_real_time_roots");
    assert_eq!(classify_function_execution(&mir, cb).0, ExecutionClass::RealTimeSafe);
}

#[test]
fn blind_realtime_hidden_lock_in_generic_helper_rejected() {
    let cases = [
        (
            "lock_new_in_generic",
            r#"
fn wrap_lock<T>(x: T) -> T {
    let lk = Lock.new(x)
    lk.with(|mut v| v)
}

@realtime
fn audio_cb(x: i32) -> i32 {
    wrap_lock(x)
}
"#,
        ),
        (
            "generic_closure_captures_lock",
            r#"
fn apply_generic<T>(x: T, f: fn(T) -> T) -> T {
    f(x)
}

@realtime
fn audio_cb(x: i32, lk: Lock<i32>) -> i32 {
    apply_generic(x, |v| {
        let _ = lk.with(|mut s| s)
        v
    })
}
"#,
        ),
        (
            "generic_takes_existing_lock",
            r#"
fn read_locked<T>(lk: Lock<T>) -> T {
    lk.with(|mut v| v)
}

@realtime
fn audio_cb(lk: Lock<i32>) -> i32 {
    read_locked(lk)
}
"#,
        ),
    ];

    let mut failures = Vec::new();
    for (name, src) in cases {
        match compile_and_verify(src, true) {
            Ok(_) => failures.push(format!("{name}: unexpectedly accepted")),
            Err(errs) => {
                if !errs.iter().any(|e| e.contains("REAL_TIME") || e.contains("NO_ALLOC")) {
                    failures.push(format!("{name}: non-RT error: {errs:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "failures:\n{}", failures.join("\n"));
}

#[test]
fn blind_generic_sharing_must_not_strip_worker_blocking_or_real_time() {
    // Regression probe for crates/slime-lower/src/generic_sharing.rs fn_fingerprint:
    // pure_id<T> and stub_blocking<T> have identical MIR bodies, differing ONLY in
    // @worker_blocking. When share_generics=true, folding stub_blocking into pure_id
    // must NOT let @realtime audio_cb silently bypass @worker_blocking enforcement!
    let src = r#"
fn pure_id<T>(x: T) -> T {
    x
}

@worker_blocking
fn stub_blocking<T>(x: T) -> T {
    x
}

pub fn normal_caller(x: i32) -> i32 {
    pure_id(x)
}

@realtime
fn audio_cb(x: i32) -> i32 {
    stub_blocking(x)
}
"#;
    let res_no_share = compile_and_verify(src, false)
        .expect_err("control (share_generics=false) must reject @worker_blocking callee in @realtime");
    assert!(
        res_no_share.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME")),
        "control expected E_BLOCKING_IN_REAL_TIME, got: {res_no_share:?}"
    );
    let res_share = compile_and_verify(src, true);
    assert!(
        matches!(&res_share, Err(errs) if errs.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME"))),
        "share_generics=true must NOT strip @worker_blocking and accept audio_cb: got {res_share:?}"
    );

    // Also test @realtime generic function paired with identical non-@realtime generic function:
    // if @realtime fn folds into non-@realtime canonical body, is_real_time must not be lost.
    let src_rt = r#"
fn normal_rec(n: i32) -> i32 {
    if n <= 0 { 0 } else { normal_rec(n - 1) }
}

@realtime
fn rt_rec(n: i32) -> i32 {
    if n <= 0 { 0 } else { rt_rec(n - 1) }
}
"#;
    let res_rt = compile_and_verify(src_rt, true)
        .expect_err("recursive @realtime function must fail even with share_generics=true");
    assert!(
        res_rt.iter().any(|e| e.contains("E_RECURSION_IN_REAL_TIME")),
        "expected E_RECURSION_IN_REAL_TIME, got: {res_rt:?}"
    );

    // Real-world audio cartridge bypass via share_generic_bodies:
    // `@no_alloc @export("dsp_process")` is NOT checked by slime-check's @real_time pass;
    // it relies on slime-mir `check_real_time_roots` AFTER `share_generic_bodies` runs!
    let src_audio = r#"
@copy
pub struct DspState { pub acc: f32 }
@copy
pub struct DspParams { pub gain: f32 }

fn pure_id<T>(x: T) -> T {
    x
}

@worker_blocking
fn blk_id<T>(x: T) -> T {
    x
}

pub fn warm(x: f32) -> f32 {
    pure_id(x)
}

@no_alloc
@export("dsp_process")
pub fn dsp_process(mut state: DspState, params: DspParams, sr: f32, mut left: [f32], mut right: [f32]) {
    let _sr = sr
    let v = blk_id(params.gain)
    state.acc = v
    if left.len() > 0usize && right.len() > 0usize {
        left[0usize] = v
        right[0usize] = v
    }
}
"#;
    let mir_noshare = compile_and_verify(src_audio, false).expect("no_alloc audio compiles");
    let pid_ns = mir_noshare.func_by_name("dsp_process").expect("dsp_process").id;
    assert!(
        check_real_time_roots(&mir_noshare, &[pid_ns]).is_err(),
        "control (share_generics=false) must reject @worker_blocking generic callee in dsp_process"
    );
    let mir_share = compile_and_verify(src_audio, true).expect("no_alloc audio compiles");
    let pid_s = mir_share.func_by_name("dsp_process").expect("dsp_process").id;
    assert!(
        check_real_time_roots(&mir_share, &[pid_s]).is_err(),
        "DEFECT: share_generics=true folded @worker_blocking blk_id into pure_id, bypassing check_real_time_roots on dsp_process!"
    );
}

#[test]
fn blind_realtime_try_channel_map_lit_format_string_and_recursion_rejected() {
    let cases = [
        (
            "chan_try_send_owned",
            r#"
@realtime
fn audio_cb(ch: Chan<u64>, v: u64) -> i32 {
    let _ = ch.try_send_owned(v)
    0i32
}
"#,
        ),
        (
            "chan_try_recv",
            r#"
@realtime
fn audio_cb(ch: Chan<u64>) -> i32 {
    ch.try_recv()
}
"#,
        ),
        (
            "format_string_alloc",
            r#"
@realtime
fn audio_cb(x: i32) -> String {
    "v={x}"
}
"#,
        ),
        (
            "string_from_alloc",
            r#"
@realtime
fn audio_cb() -> String {
    String.from("hi")
}
"#,
        ),
        (
            "mutual_recursion",
            r#"
fn ping(n: i32) -> i32 {
    if n <= 0 { 0 } else { pong(n - 1) }
}
fn pong(n: i32) -> i32 {
    if n <= 0 { 0 } else { ping(n - 1) }
}
@realtime
fn audio_cb(n: i32) -> i32 {
    ping(n)
}
"#,
        ),
    ];

    let mut failures = Vec::new();
    for (name, src) in cases {
        match compile_and_verify(src, false) {
            Ok(_) => failures.push(format!("{name}: unexpectedly accepted under @realtime")),
            Err(errs) => {
                if !errs.iter().any(|e| e.contains("REAL_TIME") || e.contains("NO_ALLOC")) {
                    failures.push(format!("{name}: non-RT error: {errs:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "failures:\n{}", failures.join("\n"));
}

#[test]
fn blind_realtime_cross_backend_parity_vm_jit_llvm() {
    use slime_cranelift::{JitOptions, LiveSession};
    use slime_llvm::{CodegenOptions, Target};
    use slime_vm::{NullCapabilities, Value, Vm};

    let src = r#"
@realtime
pub fn poly_step(x: f32, cut: f32, drive: f32) -> f32 {
    let scaled = x * cut * drive
    let clamped = if scaled > 1.0 { 1.0 } else if scaled < -1.0 { -1.0 } else { scaled }
    clamped - clamped * clamped * clamped * 0.25
}
"#;
    let mir = compile_and_verify(src, false).expect("pure @realtime kernel must pass");
    let fid = mir.func_by_name("poly_step").expect("poly_step").id;

    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit compile");
    let emitted = slime_llvm::emit_module(&mir, &CodegenOptions { target: Target::Native, ..Default::default() })
        .expect("llvm ir emit");
    assert!(emitted.llvm_ir.contains("poly_step"), "LLVM IR missing poly_step");

    let inputs = [
        (0.0_f32, 0.5_f32, 1.0_f32),
        (0.4_f32, 0.7_f32, 1.5_f32),
        (-0.8_f32, 0.9_f32, 2.0_f32),
        (1.2_f32, 0.8_f32, 1.3_f32),
        (-0.25_f32, 0.3_f32, 0.8_f32),
    ];
    let mut caps = NullCapabilities;
    for (x, cut, drive) in inputs {
        let vm_val = match vm
            .call(
                fid,
                vec![Value::F32(x), Value::F32(cut), Value::F32(drive)],
                &mut caps,
                None,
            )
            .expect("vm call")
        {
            Value::F32(v) => v,
            other => panic!("unexpected vm value {other:?}"),
        };
        let jit_val = match jit
            .call(
                fid,
                vec![Value::F32(x), Value::F32(cut), Value::F32(drive)],
                &mut caps,
            )
            .expect("jit call")
        {
            Value::F32(v) => v,
            other => panic!("unexpected jit value {other:?}"),
        };
        let scaled = (x * cut * drive).clamp(-1.0, 1.0);
        let oracle = scaled - scaled * scaled * scaled * 0.25;
        assert_eq!(vm_val.to_bits(), oracle.to_bits(), "VM mismatch vs oracle for ({x},{cut},{drive})");
        assert_eq!(jit_val.to_bits(), oracle.to_bits(), "JIT mismatch vs oracle for ({x},{cut},{drive})");
    }
}
