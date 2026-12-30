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
