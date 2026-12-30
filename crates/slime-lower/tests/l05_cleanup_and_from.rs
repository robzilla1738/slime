//! L05 runtime proof: `From` conversion via `?` (including owned `take`, borrow,
//! generic `impl<T> From<T> for Wrap<T>`), error source chains, zero success-path
//! allocation overhead, and exact resource destruction counts across every branch
//! including failing cleanup.

use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::ownership::check_and_insert_drops;
use slime_vm::{Value, Vm};

fn prepare(name: &str, src: &str) -> slime_mir::Module {
    let mut m = compile_to_mir_for_target(name, src, BuildProfile::Release, PointerWidth::W64)
        .unwrap_or_else(|diags| panic!("{name}: compile failed:\n{diags:#?}"));
    let _ = check_and_insert_drops(&mut m);
    m
}

#[test]
fn generic_from_and_owned_from_and_zero_cost_ok_path() {
    let src = r#"
trait From<T> { fn from(take val: T) -> Self }

struct IoErr {
    detail: String,
    code: i32,
}

struct AppErr {
    tag: i32,
    cause: String,
}

impl From<IoErr> for AppErr {
    fn from(take val: IoErr) -> AppErr {
        AppErr { tag: 100 + val.code, cause: val.detail }
    }
}

struct Wrap<T> {
    inner: T,
}

impl<T> From<T> for Wrap<T> {
    fn from(take val: T) -> Wrap<T> {
        Wrap { inner: val }
    }
}

fn read_io(fail: bool) -> Result<i32, IoErr> {
    if fail { Err(IoErr { detail: String.from("disk"), code: 7 }) } else { Ok(42) }
}

fn load_app(fail: bool) -> Result<i32, AppErr> {
    let v = read_io(fail)?;
    Ok(v + 1)
}

fn load_wrap(fail: bool) -> Result<i32, Wrap<IoErr>> {
    let v = read_io(fail)?;
    Ok(v + 2)
}

fn wrap_generic<E>(r: Result<i32, E>) -> Result<i32, Wrap<E>> {
    let v = r?;
    Ok(v + 3)
}

pub fn run_app(fail: bool) -> i32 {
    match load_app(fail) {
        Ok(v) => v,
        Err(e) => e.tag + e.cause.len().to_i32(),
    }
}

pub fn run_wrap(fail: bool) -> i32 {
    match load_wrap(fail) {
        Ok(v) => v,
        Err(w) => w.inner.code * 10 + w.inner.detail.len().to_i32(),
    }
}

pub fn run_wrap_generic(fail: bool) -> i32 {
    match wrap_generic(read_io(fail)) {
        Ok(v) => v,
        Err(w) => w.inner.code * 10 + w.inner.detail.len().to_i32(),
    }
}
"#;
    let m = prepare("l05_from", src);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");

    for (fn_name, arg, expected, expect_zero_alloc) in [
        ("run_app", false, 43, true),
        ("run_app", true, 111, false),
        ("run_wrap", false, 44, true),
        ("run_wrap", true, 74, false),
        ("run_wrap_generic", false, 45, true),
        ("run_wrap_generic", true, 74, false),
    ] {
        let before = (
            vm.alloc_count,
            vm.drop_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        let vr = vm.call_by_name(fn_name, vec![Value::Bool(arg)]).expect("vm");
        let jr = jit
            .call_by_name(fn_name, vec![Value::Bool(arg)])
            .expect("jit");
        assert_eq!(vr, Value::I32(expected), "{fn_name}({arg}) vm");
        assert_eq!(jr, Value::I32(expected), "{fn_name}({arg}) jit");
        let delta = (
            vm.alloc_count - before.0,
            vm.drop_count - before.1,
            jit.alloc_count() - before.2,
            jit.drop_count() - before.3,
        );
        if expect_zero_alloc {
            assert_eq!(delta, (0, 0, 0, 0), "{fn_name}({arg}) ok path must not allocate");
        } else {
            assert_eq!(delta.0, delta.1, "{fn_name}({arg}) vm leak: {delta:?}");
            assert_eq!(delta.2, delta.3, "{fn_name}({arg}) jit leak: {delta:?}");
        }
    }
}

#[test]
fn cleanup_counts_under_defer_errdefer_and_failing_cleanup() {
    let src = r#"
@copy enum E { Fail, CleanupFail }

fn alloc_buf() -> Vec<u32> {
    Vec.with_capacity(4usize)
}

fn step(fail: bool) -> Result<i32, E> {
    if fail { Err(E.Fail) } else { Ok(1) }
}

fn close_resource(mut log: Vec<i32>, id: i32, fail_close: bool) -> Result<(), E> {
    log.push(id)
    if fail_close { Err(E.CleanupFail) } else { Ok(()) }
}

fn run_branches(mode: i32, mut log: Vec<i32>) -> Result<i32, E> {
    let b1 = alloc_buf()
    defer {
        let _ = close_resource(mut log, 1, mode == 4)
    }
    errdefer {
        let _ = close_resource(mut log, 2, mode == 5 || mode == 6)
    }
    if mode == 1 {
        return Ok(10 + b1.len().to_i32())
    }
    let b2 = alloc_buf()
    defer {
        let _ = close_resource(mut log, 3, mode == 4)
    }
    if mode == 2 || mode == 6 {
        return Err(E.Fail)
    }
    let _ = step(mode == 3)?
    Ok(20 + b1.len().to_i32() + b2.len().to_i32())
}

pub fn check_mode(mode: i32) -> i32 {
    let mut log: Vec<i32> = Vec.new()
    let code = match run_branches(mode, mut log) {
        Ok(v) => v,
        Err(E.Fail) => -1,
        Err(E.CleanupFail) => -2,
    }
    let mut encoded = 0
    for item in log {
        encoded = encoded * 10 + item
    }
    code * 1000 + encoded
}
"#;
    let m = prepare("l05_cleanup", src);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    // mode 0: Ok fallthrough -> defers 3, 1 (no errdefer) -> 20031
    // mode 1: early return Ok -> defer 1 (no errdefer) -> 10001
    // mode 2: early return Err -> defer 3, errdefer 2, defer 1 -> -1000 + 321 = -679
    // mode 3: `?` error -> defer 3, errdefer 2, defer 1 -> -1000 + 321 = -679
    // mode 4: failing defer cleanup still runs remaining cleanups (3, 1) -> 20031
    // mode 5: failing errdefer cleanup does not run on fallthrough -> 20031
    // mode 6: failing errdefer cleanup on Err exit still runs outer defer (3, 2, 1) -> -679
    for (mode, expected) in [
        (0, 20031),
        (1, 10001),
        (2, -679),
        (3, -679),
        (4, 20031),
        (5, 20031),
        (6, -679),
    ] {
        let before = (
            vm.alloc_count,
            vm.drop_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        let vr = vm.call_by_name("check_mode", vec![Value::I32(mode)]).expect("vm");
        let jr = jit
            .call_by_name("check_mode", vec![Value::I32(mode)])
            .expect("jit");
        assert_eq!(vr, Value::I32(expected), "mode {mode} vm");
        assert_eq!(jr, Value::I32(expected), "mode {mode} jit");
        let (va, vd, ja, jd) = (
            vm.alloc_count - before.0,
            vm.drop_count - before.1,
            jit.alloc_count() - before.2,
            jit.drop_count() - before.3,
        );
        assert_eq!(va, vd, "mode {mode} vm alloc/drop mismatch: {va} vs {vd}");
        assert_eq!(ja, jd, "mode {mode} jit alloc/drop mismatch: {ja} vs {jd}");
    }
}

#[test]
fn borrow_mode_from_drops_source_error_once_without_leak_or_double_drop() {
    let src = r#"
trait From<T> { fn from(val: T) -> Self }

struct SrcErr {
    msg: String,
    code: i32,
}

struct DstErr {
    len: i32,
    code: i32,
}

impl From<SrcErr> for DstErr {
    fn from(val: SrcErr) -> DstErr {
        DstErr { len: val.msg.len().to_i32(), code: val.code }
    }
}

fn fail_src(fail: bool) -> Result<i32, SrcErr> {
    if fail { Err(SrcErr { msg: String.from("hello"), code: 9 }) } else { Ok(7) }
}

fn propagate(fail: bool) -> Result<i32, DstErr> {
    let v = fail_src(fail)?
    Ok(v)
}

pub fn run(fail: bool) -> i32 {
    match propagate(fail) {
        Ok(v) => v,
        Err(e) => e.code * 10 + e.len,
    }
}
"#;
    let m = prepare("l05_borrow_from", src);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    for (fail, expected) in [(false, 7), (true, 95)] {
        let before = (
            vm.alloc_count,
            vm.drop_count,
            jit.alloc_count(),
            jit.drop_count(),
        );
        assert_eq!(
            vm.call_by_name("run", vec![Value::Bool(fail)]).expect("vm"),
            Value::I32(expected),
            "vm fail={fail}"
        );
        assert_eq!(
            jit.call_by_name("run", vec![Value::Bool(fail)]).expect("jit"),
            Value::I32(expected),
            "jit fail={fail}"
        );
        let (va, vd, ja, jd) = (
            vm.alloc_count - before.0,
            vm.drop_count - before.1,
            jit.alloc_count() - before.2,
            jit.drop_count() - before.3,
        );
        if !fail {
            assert_eq!((va, vd, ja, jd), (0, 0, 0, 0), "ok path must not allocate");
        } else {
            assert_eq!(va, vd, "vm leak/double-drop: {va} vs {vd}");
            assert_eq!(ja, jd, "jit leak/double-drop: {ja} vs {jd}");
        }
    }
}

#[test]
fn defer_runs_on_break_and_continue_in_lifo_order() {
    let src = r#"
pub fn run() -> i32 {
    let mut log: Vec<i32> = Vec.new()
    let mut i = 0
    while i < 3 {
        i = i + 1
        defer { log.push(i * 10) }
        if i == 1 {
            defer { log.push(1) }
            continue
        }
        if i == 2 {
            defer { log.push(2) }
            break
        }
    }
    let mut out = 0
    for x in log {
        out = out * 100 + x
    }
    out
}
"#;
    let m = prepare("l05_loop_defer", src);
    let mut vm = Vm::new(&m);
    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
    // iter 1: continue runs inner defer (1), then outer defer (10)
    // iter 2: break runs inner defer (2), then outer defer (20)
    let expected = 1_10_02_20;
    assert_eq!(vm.call_by_name("run", vec![]).expect("vm"), Value::I32(expected));
    assert_eq!(jit.call_by_name("run", vec![]).expect("jit"), Value::I32(expected));
}
