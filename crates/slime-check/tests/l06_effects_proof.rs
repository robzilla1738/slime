//! L06 proof-first baseline tests for composable resource effects:
//! 1. Higher-order capability propagation (closures + private HOFs + generic pure callbacks).
//! 2. Effects as type parameters (`pub fn apply<T, E>(cb: fn(T) -> T uses { E }, x: T) -> T uses { E }`).
//! 3. Differentiating `may_park`, `worker_blocking`, and `real_time` with full call chains.
//! 4. Separating capability from provider/grant (user-declared capability provider conformance).
//! 5. `Console` effect in Edition 0.5 vs default grant on `Edition::V04` / `main` / `test`.

use slime_diagnostics::{Diagnostic, FileId};
use slime_syntax::Edition;

fn check_with_edition(src: &str, edition: Edition) -> Vec<Diagnostic> {
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, edition);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    slime_check::check_module_with_edition(&hir, edition)
        .diagnostics
        .into_vec()
}

fn errors(src: &str, edition: Edition) -> Vec<(String, String)> {
    check_with_edition(src, edition)
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| {
            let code = d.code.map(|c| c.as_str().to_owned()).unwrap_or_default();
            (code, d.message)
        })
        .collect()
}

fn errors_full(src: &str, edition: Edition) -> Vec<String> {
    check_with_edition(src, edition)
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| {
            let code = d.code.map(|c| c.as_str()).unwrap_or("");
            let helps = d.helps.join(" | ");
            format!("{code}: {} [{}]", d.message, helps)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Passing controls (must pass both before and after L06)
// ---------------------------------------------------------------------------

#[test]
fn control_direct_private_clock_infers_and_pub_requires_uses() {
    let ok = r#"
fn read_dt() -> f32 { Clock.delta_secs() }
pub fn step() -> f32 uses { Clock } { read_dt() }
"#;
    let errs = errors(ok, Edition::V04);
    assert!(errs.is_empty(), "control should pass: {errs:?}");

    let bad = r#"
fn read_dt() -> f32 { Clock.delta_secs() }
pub fn step() -> f32 { read_dt() }
"#;
    let errs = errors(bad, Edition::V04);
    assert!(
        errs.iter().any(|(c, m)| c == "E0315" && m.contains("Clock")),
        "pub fn missing uses {{ Clock }} must fail E0315: {errs:?}"
    );
}

#[test]
fn control_v04_println_needs_no_uses() {
    let src = r#"
pub fn greet() {
    println("hello")
}
"#;
    let errs = errors(src, Edition::V04);
    assert!(errs.is_empty(), "Edition 0.4 control must keep working: {errs:?}");
}

// ---------------------------------------------------------------------------
// L06 gaps (expected to fail before fix, pass after fix)
// ---------------------------------------------------------------------------

#[test]
fn effect_type_param_pure_callback_adds_no_cap_and_clock_propagates() {
    let src = r#"
pub fn apply<T, E>(cb: fn(T) -> T uses { E }, x: T) -> T uses { E } {
    cb(x)
}

fn inc(x: i32) -> i32 { x + 1 }

pub fn pure_entry() -> i32 {
    apply(inc, 41)
}
"#;
    let errs = errors_full(src, Edition::V04);
    assert!(
        errs.is_empty(),
        "generic pure callback with effect param E must require zero capabilities: {errs:?}"
    );

    let bad_clock = r#"
pub fn apply<T, E>(cb: fn(T) -> T uses { E }, x: T) -> T uses { E } {
    cb(x)
}

fn tick(_x: f32) -> f32 uses { Clock } { Clock.delta_secs() }

pub fn missing_clock() -> f32 {
    apply(tick, 0.0f32)
}
"#;
    let errs = errors_full(bad_clock, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0315") && e.contains("Clock") && !e.contains("`E`")),
        "effectful callback must substitute E -> Clock, not demand literal E: {errs:?}"
    );
}

#[test]
fn hof_closure_capability_propagates_to_public_caller() {
    let src = r#"
fn invoke(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn missing_clock_via_closure() -> f32 {
    invoke(|| Clock.delta_secs())
}
"#;
    let errs = errors_full(src, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0315") && e.contains("Clock")),
        "closure using Clock passed to private HOF must require Clock on pub caller: {errs:?}"
    );

    let pure_src = r#"
fn invoke(cb: fn(i32) -> i32, x: i32) -> i32 {
    cb(x)
}

pub fn pure_caller() -> i32 {
    invoke(|v| v + 1, 9)
}
"#;
    let pure_errs = errors_full(pure_src, Edition::V04);
    assert!(
        pure_errs.is_empty(),
        "pure closure through private HOF must stay pure: {pure_errs:?}"
    );

    let sibling_src = r#"
fn invoke(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn clock_caller() -> f32 uses { Clock } {
    invoke(|| Clock.delta_secs())
}

pub fn pure_sibling() -> f32 {
    invoke(|| 1.0f32)
}
"#;
    let sib_errs = errors_full(sibling_src, Edition::V04);
    assert!(
        sib_errs.is_empty(),
        "pure sibling calling private HOF must NOT inherit Clock from another caller's closure: {sib_errs:?}"
    );

    let pure_bound_src = r#"
pub fn pure_hof(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn caller() -> f32 uses { Clock } {
    pure_hof(|| Clock.delta_secs())
}
"#;
    let bound_errs = errors_full(pure_bound_src, Edition::V04);
    assert!(
        bound_errs.iter().any(|e| e.contains("E0315") && e.contains("Clock")),
        "passing a Clock closure to a pure exported HOF must fail E0315: {bound_errs:?}"
    );
}

#[test]
fn blocking_callback_to_real_time_caller_fails_with_full_call_chain() {
    let src = r#"
fn disk_touch(path: str) -> bool uses { Fs } {
    match Fs.exists(path) {
        Ok(v) => v,
        Err(_) => false,
    }
}

fn middle(cb: fn(str) -> bool uses { Fs }, path: str) -> bool uses { Fs } {
    cb(path)
}

@real_time
pub fn audio_cb(path: str) -> bool uses { Fs } {
    middle(disk_touch, path)
}
"#;
    let errs = errors_full(src, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME")
            && e.contains("audio_cb")
            && e.contains("middle")
            && e.contains("disk_touch")),
        "expected E_BLOCKING_IN_REAL_TIME with full call chain audio_cb -> middle -> disk_touch: {errs:?}"
    );
}

#[test]
fn differentiates_may_park_from_worker_blocking_and_real_time() {
    let park_in_rt = r#"
fn wait_chan(ch: Chan<i32>) -> i32 {
    match ch.recv() {
        Some(v) => v,
        None => 0,
    }
}

@real_time
pub fn dsp_step(ch: Chan<i32>) -> i32 {
    wait_chan(ch)
}
"#;
    let errs = errors_full(park_in_rt, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_PARK_IN_REAL_TIME") && e.contains("dsp_step") && e.contains("wait_chan")),
        "expected E_PARK_IN_REAL_TIME distinguishing parking from blocking: {errs:?}"
    );

    let block_in_park = r#"
fn read_disk(path: str) -> bool uses { Fs } {
    match Fs.exists(path) {
        Ok(v) => v,
        Err(_) => false,
    }
}

@may_park
pub fn async_handler(path: str) -> bool uses { Fs } {
    read_disk(path)
}
"#;
    let errs = errors_full(block_in_park, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_BLOCKING_IN_MAY_PARK") && e.contains("async_handler") && e.contains("read_disk")),
        "expected E_BLOCKING_IN_MAY_PARK when @may_park calls worker-blocking op: {errs:?}"
    );

    let valid_rt = r#"
@real_time
pub fn gain(sample: f32, amount: f32) -> f32 {
    sample * amount
}
"#;
    let errs = errors_full(valid_rt, Edition::V04);
    assert!(errs.is_empty(), "@real_time pure function must pass: {errs:?}");

    let valid_park = r#"
@may_park
pub fn recv_one(ch: Chan<i32>) -> i32 {
    match ch.recv() {
        Some(v) => v,
        None => 0,
    }
}
"#;
    let errs = errors_full(valid_park, Edition::V04);
    assert!(errs.is_empty(), "@may_park channel recv must pass: {errs:?}");
}

#[test]
fn user_provider_conformance_rejects_missing_or_mismatched_ops() {
    let bad = r#"
capability Kv {
    fn get(key: i32) -> i32
}

struct BadProvider {
    x: i32,
}

impl BadProvider {
    fn get(self, key: bool) -> i32 { self.x }
}

pub fn run() -> i32 {
    let p = BadProvider { x: 1 }
    with { Kv: p } { Kv.get(1) }
}
"#;
    let errs = errors_full(bad, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0315") || e.contains("E0301")),
        "mismatched provider signature for user capability Kv must be rejected: {errs:?}"
    );

    let missing = r#"
capability Kv {
    fn get(key: i32) -> i32
}

struct EmptyProvider {
    x: i32,
}

pub fn run() -> i32 {
    let p = EmptyProvider { x: 1 }
    with { Kv: p } { Kv.get(1) }
}
"#;
    let errs = errors_full(missing, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0310") || e.contains("E0315")),
        "provider missing capability op must be rejected: {errs:?}"
    );
}

#[test]
fn v05_requires_console_effect_on_pub_fn_and_grants_main_by_default() {
    let pub_missing = r#"
pub fn greet() {
    println("hi")
}
"#;
    let errs = errors_full(pub_missing, Edition::V05);
    assert!(
        errs.iter().any(|e| e.contains("E0315") && e.contains("Console")),
        "Edition 0.5 pub fn calling println must require Console effect: {errs:?}"
    );

    let pub_ok = r#"
pub fn greet() uses { Console } {
    println("hi")
}
"#;
    let errs = errors_full(pub_ok, Edition::V05);
    assert!(errs.is_empty(), "Edition 0.5 pub fn with uses {{ Console }} must pass: {errs:?}");

    let main_ok = r#"
fn helper() {
    println("hi")
}
pub fn main() {
    helper()
}
"#;
    let errs = errors_full(main_ok, Edition::V05);
    assert!(
        errs.is_empty(),
        "Edition 0.5 main must be granted Console by default and private helper infers it: {errs:?}"
    );
}

#[test]
fn round2_may_park_rejects_unknown_indirect_callback() {
    let src = r#"
@may_park
pub fn call_cb(cb: fn() -> i32) -> i32 {
    cb()
}
"#;
    let errs = errors_full(src, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_INDIRECT_IN_MAY_PARK")),
        "@may_park must reject unknown indirect callback: {errs:?}"
    );
}

#[test]
fn round2_real_time_catches_reassignment_captures_format_comptime_and_allocs() {
    let reassign = r#"
fn pure_op() -> i32 { 1 }
fn stall() -> i32 uses { Fs } {
    match Fs.exists("x") { Ok(_) => 1, Err(_) => 0 }
}

@real_time
pub fn cb(flag: bool) -> i32 uses { Fs } {
    let mut f = pure_op
    if flag {
        f = stall
    }
    f()
}
"#;
    let errs = errors_full(reassign, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME") && e.contains("stall")),
        "mutable callback reassignment must be tracked in @real_time: {errs:?}"
    );

    let captured = r#"
fn stall() -> i32 uses { Fs } {
    match Fs.exists("x") { Ok(_) => 1, Err(_) => 0 }
}
fn run_cb(f: fn() -> i32 uses { Fs }) -> i32 uses { Fs } { f() }

@real_time
pub fn cb() -> i32 uses { Fs } {
    let c1 = || stall()
    let c2 = || c1()
    run_cb(c2)
}
"#;
    let errs = errors_full(captured, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME") && e.contains("stall")),
        "nested captured closure must retain outer closure binding and report stall: {errs:?}"
    );

    let fmt = r#"
@real_time
pub fn fmt_sample(x: i32) -> String {
    "val={x}"
}
"#;
    let errs = errors_full(fmt, Edition::V05);
    assert!(
        errs.iter().any(|e| e.contains("E_ALLOC_IN_REAL_TIME")),
        "FormatString must be rejected in @real_time: {errs:?}"
    );

    let with_cap = r#"
@real_time
pub fn alloc_both(path: str) -> bool uses { Fs } {
    let _buf: Vec<i32> = Vec.with_capacity(8usize)
    match Fs.exists(path) { Ok(v) => v, Err(_) => false }
}
"#;
    let errs = errors_full(with_cap, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_BLOCKING_IN_REAL_TIME"))
            && errs.iter().any(|e| e.contains("E_ALLOC_IN_REAL_TIME")),
        "E_ALLOC_IN_REAL_TIME must not be suppressed when suspend != RealTimeSafe: {errs:?}"
    );

    let str_from = r#"
@real_time
pub fn make_str() -> String {
    String.from("hi")
}
"#;
    let errs = errors_full(str_from, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E_ALLOC_IN_REAL_TIME")),
        "String.from must be rejected in @real_time: {errs:?}"
    );
}

#[test]
fn round2_callback_bounds_track_locals_aliases_branches_and_tuples() {
    let local_cb = r#"
pub fn run_pure(cb: fn() -> f32) -> f32 { cb() }

pub fn caller() -> f32 uses { Clock } {
    let cb = || Clock.delta_secs()
    run_pure(cb)
}
"#;
    assert!(
        errors_full(local_cb, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("Clock")),
        "local closure passed to pure HOF must fail E0315"
    );

    let alias_hof = r#"
pub fn run_pure(cb: fn() -> f32) -> f32 { cb() }

pub fn caller() -> f32 uses { Clock } {
    let h = run_pure
    h(|| Clock.delta_secs())
}
"#;
    assert!(
        errors_full(alias_hof, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("Clock")),
        "local alias to pure HOF must enforce callback bounds"
    );

    let branch_cb = r#"
fn pure_fn() -> f32 { 1.0f32 }
fn tick() -> f32 uses { Clock } { Clock.delta_secs() }
pub fn run_pure(cb: fn() -> f32) -> f32 { cb() }

pub fn caller(flag: bool) -> f32 uses { Clock } {
    let cb = if flag { pure_fn } else { tick }
    run_pure(cb)
}
"#;
    assert!(
        errors_full(branch_cb, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("Clock")),
        "if-selected callback passed to pure HOF must enforce callback bounds"
    );

    let tuple_cb = r#"
fn tick() -> f32 uses { Clock } { Clock.delta_secs() }
pub fn pair<E>(cbs: (fn() -> f32 uses { E }, fn() -> f32)) -> f32 uses { E } {
    cbs.0() + cbs.1()
}

pub fn caller() -> f32 uses { Clock } {
    pair((tick, tick))
}
"#;
    assert!(
        errors_full(tuple_cb, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("Clock")),
        "second pure callback in tuple param must still reject Clock"
    );
}

#[test]
fn round2_provider_conformance_and_fs_narrowing_are_strict() {
    let bogus_builtin = r#"
struct Bogus { x: i32 }
fn read_dt() -> f32 uses { Clock } { Clock.delta_secs() }
pub fn run() -> f32 {
    let b = Bogus { x: 1i32 }
    with { Clock: b } { read_dt() }
}
"#;
    assert!(
        errors_full(bogus_builtin, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("Clock")),
        "unrelated struct must not provide built-in Clock"
    );

    let self_provide = r#"
capability Kv {
    fn get(key: i32) -> i32
}
pub fn run() -> i32 {
    with { Kv: Kv } { Kv.get(1) }
}
"#;
    assert!(
        errors_full(self_provide, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("cannot be bound as its own provider")),
        "user capability must not provide itself"
    );

    let mode_mismatch = r#"
capability Kv {
    fn set(val: i32) -> i32
}
struct P { x: i32 }
impl P {
    fn set(self, mut val: i32) -> i32 { val }
}
pub fn run() -> i32 {
    let p = P { x: 1 }
    with { Kv: p } { Kv.set(2) }
}
"#;
    assert!(
        errors_full(mode_mismatch, Edition::V04)
            .iter()
            .any(|e| e.contains("E0301") && e.contains("mode")),
        "provider ParamMode mismatch must fail E0301"
    );

    let extra_cap = r#"
capability Kv {
    fn get(key: i32) -> i32
}
struct P { x: i32 }
impl P {
    fn get(self, key: i32) -> i32 uses { Fs } {
        let _ = Fs.exists("a")
        key
    }
}
pub fn run() -> i32 uses { Fs } {
    let p = P { x: 1 }
    with { Kv: p } { Kv.get(1) }
}
"#;
    assert!(
        errors_full(extra_cap, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("undeclared capability `Fs`")),
        "provider method requiring undeclared extra capability must fail E0315"
    );

    let blocking_for_rt = r#"
capability Dsp {
    @real_time
    fn step(x: i32) -> i32
}
struct Slow {}
impl Slow {
    @worker_blocking
    fn step(self, x: i32) -> i32 { x }
}
pub fn run() -> i32 {
    let s = Slow {}
    with { Dsp: s } { Dsp.step(1) }
}
"#;
    assert!(
        errors_full(blocking_for_rt, Edition::V04)
            .iter()
            .any(|e| e.contains("E0315") && e.contains("@real_time")),
        "@worker_blocking provider method must fail @real_time capability op"
    );

    let fs_widen = r#"
pub fn bad() {
    with { Fs.read_only("root") } {
        with { Fs.rooted("sub") } {
            let _ = Fs.exists("a")
        }
    }
}
"#;
    let errs = errors_full(fs_widen, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0315") && e.contains("widen")),
        "nesting Fs.rooted inside Fs.read_only must fail E0315 (not E0310): {errs:?}"
    );
    assert!(
        !errs.iter().any(|e| e.contains("E0310")),
        "Fs.read_only and Fs.rooted must be recognized provider ctors: {errs:?}"
    );

    let fs_narrow_ok = r#"
pub fn ok() {
    with { Fs.read_only("root") } {
        with { Fs.rooted("sub", read_only: true) } {
            let _ = Fs.exists("a")
        }
    }
}
"#;
    assert!(
        errors_full(fs_narrow_ok, Edition::V04).is_empty(),
        "narrowing Fs.read_only -> Fs.rooted(read_only: true) must pass"
    );
}

#[test]
fn round2_window_and_audio_ops_and_console_rewriter_and_suggestions() {
    let media_ok = r#"
pub fn frame() -> f32 uses { Window, Audio } {
    Window.open(800u32, 600u32)
    let _w = Window.width()
    let _h = Window.height()
    let _open = Window.is_open()
    Window.close()
    let _sr = Audio.sample_rate()
    Audio.push_sample(0.25f32)
    let _n = Audio.buffered()
    Audio.next_sample()
}
"#;
    let errs = errors_full(media_ok, Edition::V04);
    assert!(errs.is_empty(), "Window and Audio ops must check cleanly: {errs:?}");

    let media_missing = r#"
pub fn bad() -> u32 {
    Window.width() + Audio.sample_rate()
}
"#;
    let errs = errors_full(media_missing, Edition::V04);
    assert!(
        errs.iter().any(|e| e.contains("E0315") && e.contains("Window"))
            && errs.iter().any(|e| e.contains("E0315") && e.contains("Audio")),
        "Window and Audio calls must require their capabilities: {errs:?}"
    );

    let src = r#"
struct Logger {}
impl Logger {
    fn emit(self) {
        println("hi")
    }
}
fn gen_log<T>(x: T) {
    println("gen")
    let _ = x
}
pub fn via_method(l: Logger) {
    l.emit()
}
pub fn via_generic() {
    gen_log.<i32>(7)
}
pub fn via_alias() {
    let f = gen_log.<i32>
    f(1)
}
pub fn via_closure() {
    let c = || println("cl")
    c()
}
pub fn main() {
    println("ok")
}
"#;
    let (rewritten, edits) = slime_check::rewrite_console_uses(src, Edition::V05);
    assert_eq!(edits.len(), 4, "expected 4 Console edits, got {edits:?}");
    let (second, edits2) = slime_check::rewrite_console_uses(&rewritten, Edition::V05);
    assert_eq!(second, rewritten);
    assert!(edits2.is_empty(), "rewriter must be idempotent: {edits2:?}");
    let after_errs = errors_full(&rewritten, Edition::V05);
    assert!(
        after_errs.is_empty(),
        "rewritten source must pass Edition::V05: {after_errs:?}\n{rewritten}"
    );

    let with_existing_uses = r#"
pub fn log_clock() -> f32 uses { Clock } {
    println("tick")
    Clock.delta_secs()
}
"#;
    let diags = check_with_edition(with_existing_uses, Edition::V05);
    let console_diag = diags
        .iter()
        .find(|d| d.code.is_some_and(|c| c.as_str() == "E0315") && d.message.contains("Console"))
        .expect("expected E0315 for Console");
    assert!(
        console_diag
            .suggestions
            .iter()
            .any(|s| s.message.contains("Clock, Console")),
        "expected suggestion mentioning existing uses clause: {:?}",
        console_diag.suggestions
    );
}
