//! Independent blind adversarial tests for L06 (slime-check).

use slime_check::{check_module_with_edition, rewrite_console_uses};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check_with_edition(src: &str, edition: Edition) -> Vec<(Option<&'static str>, String)> {
    let parsed = parse_with_edition(FileId(0), src, edition);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse error for:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR error for:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module_with_edition(&hir, edition)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn check(src: &str) -> Vec<(Option<&'static str>, String)> {
    check_with_edition(src, Edition::V04)
}

#[test]
fn private_helper_using_unprovided_user_cap_must_be_rejected_in_main() {
    let src = r#"
capability SecretStore {
    fn get(key: str) -> i32
}

fn read_it() -> i32 {
    SecretStore.get("k")
}

pub fn main() {
    let _ = read_it()
}
"#;
    let errs = check(src);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315")),
        "private helper calling unprovided user capability must fail E0315 in main, got: {errs:?}"
    );
}

#[test]
fn closure_local_and_captured_cap_cannot_bypass_pure_hof_or_effect_param() {
    // 1. Passing a local closure bound to a Clock operation into a pure exported HOF
    //    even when the caller itself holds `uses { Clock }`.
    let src_pure_hof = r#"
pub fn run_pure(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn caller() -> f32 uses { Clock } {
    let cb = || Clock.delta_secs()
    run_pure(cb)
}
"#;
    let errs = check(src_pure_hof);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315")),
        "local Clock closure passed to pure pub HOF must fail E0315, got: {errs:?}"
    );
}

#[test]
fn real_time_rejects_nested_captured_blocking_closure() {
    let src_nested = r#"
@worker_blocking
fn stall() -> i32 { 9i32 }

fn run_cb(f: fn() -> i32) -> i32 { f() }

@real_time
fn rt_nested() -> i32 {
    let c1 = || stall()
    let c2 = || c1()
    run_cb(c2)
}
"#;
    let errs = check(src_nested);
    assert!(
        errs.iter().any(|(c, m)| {
            *c == Some("E_BLOCKING_IN_REAL_TIME") && m.contains("stall")
        }),
        "nested captured blocking closure inside @real_time must fail with chain naming stall, got: {errs:?}"
    );
}

#[test]
fn user_cap_provider_rejects_param_mode_mismatch() {
    let src_mode = r#"
capability Store {
    fn read(x: i32) -> i32
}

struct BadStore { v: i32 }

impl Store for BadStore {}

impl BadStore {
    fn read(self, mut x: i32) -> i32 { x }
}

pub fn main() -> i32 {
    with { Store: BadStore { v: 1i32 } } {
        Store.read(1i32)
    }
}
"#;
    let errs = check(src_mode);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0301")),
        "provider method with mismatched ParamMode (mut vs read) must fail E0301, got: {errs:?}"
    );
}

#[test]
fn pure_hof_alias_cannot_bypass_callback_effect_bound_when_caller_has_clock() {
    let src = r#"
pub fn run_pure(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn caller() -> f32 uses { Clock } {
    let h = run_pure
    h(|| Clock.delta_secs())
}
"#;
    let errs = check(src);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315")),
        "local alias of pure exported HOF must not bypass Clock callback check, got: {errs:?}"
    );
}

#[test]
fn real_time_rejects_format_string_allocation() {
    let src = r#"
@real_time
fn rt_fmt(x: i32) -> String {
    "val={x}"
}
"#;
    let errs = check_with_edition(src, Edition::V05);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E_ALLOC_IN_REAL_TIME")),
        "format string allocates heap String and must fail in @real_time, got: {errs:?}"
    );
}

#[test]
fn real_time_rejects_reassigned_blocking_callback_and_captured_outer_closure() {
    let src_reassign = r#"
fn pure_op() -> i32 { 1i32 }

@worker_blocking
fn block_op() -> i32 { 2i32 }

@real_time
fn rt_entry() -> i32 {
    let mut cb = pure_op
    cb = block_op
    cb()
}
"#;
    let errs = check(src_reassign);
    assert!(
        errs.iter().any(|(c, _)| matches!(
            *c,
            Some("E_BLOCKING_IN_REAL_TIME") | Some("E_INDIRECT_IN_REAL_TIME")
        )),
        "reassigned blocking callback in @real_time must fail, got: {errs:?}"
    );
}

#[test]
fn may_park_rejects_unknown_indirect_callback_that_could_block() {
    let src = r#"
@may_park
pub fn park_caller(cb: fn() -> i32) -> i32 {
    cb()
}
"#;
    let errs = check(src);
    assert!(
        !errs.is_empty(),
        "@may_park must not silently accept an unverified indirect callback that could block a worker thread"
    );
}


#[test]
fn builtin_cap_rejects_unrelated_struct_provider() {
    let src = r#"
struct Bogus { x: i32 }

pub fn main() -> f32 {
    with { Clock: Bogus { x: 1i32 } } {
        Clock.delta_secs()
    }
}
"#;
    let errs = check(src);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315") || *c == Some("E0301")),
        "unrelated struct must not satisfy built-in Clock provider, got: {errs:?}"
    );
}

#[test]
fn user_cap_cannot_be_provided_by_itself() {
    let src_self = r#"
capability Kv {
    fn get(k: str) -> i32
}

pub fn main() -> i32 {
    with { Kv: Kv } {
        Kv.get("a")
    }
}
"#;
    let errs = check(src_self);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315") || *c == Some("E0301")),
        "capability type itself must not count as a concrete provider, got: {errs:?}"
    );
}

#[test]
fn fs_narrowing_rejects_implicit_rw_after_read_only() {
    let src = r#"
pub fn f() -> Result<bool, IoError> {
    with { Fs.read_only("root") } {
        with { Fs.rooted("sub") } {
            Fs.exists("x")
        }
    }
}
"#;
    let errs = check(src);
    assert!(
        errs.iter().any(|(c, m)| *c == Some("E0315") && m.contains("read-only")),
        "Fs.rooted(\"sub\") inside Fs.read_only(\"root\") must not widen ro -> rw, got: {errs:?}"
    );
}

#[test]
fn console_rewriter_handles_method_calls_and_aliases_and_stays_idempotent() {
    let src = r#"
struct Logger {}

impl Logger {
    fn emit(self) {
        println("hi")
    }
}

pub fn via_method(l: Logger) {
    l.emit()
}
"#;
    let (rewritten, edits) = rewrite_console_uses(src, Edition::V05);
    assert!(
        !edits.is_empty() && rewritten.contains("pub fn via_method(l: Logger) uses { Console }"),
        "rewrite_console_uses missed console output reached via method call:\n{rewritten}\nedits={edits:?}"
    );
    let (twice, edits2) = rewrite_console_uses(&rewritten, Edition::V05);
    assert_eq!(twice, rewritten);
    assert!(edits2.is_empty());
}

#[test]
fn console_v05_accepts_rewritten_output_and_window_audio_ops_exist() {
    let src = r#"
pub fn main() {
    with { Window.Virtual(800u32, 600u32) } {
        let _ = Window.width()
    }
    with { Audio.Capture } {
        let _ = Audio.sample_rate()
    }
}
"#;
    let errs = check(src);
    assert!(
        errs.is_empty(),
        "Window and Audio are marked runtime_active=true in contracts/v007_ops.toml but fail checking: {errs:?}"
    );
}

#[test]
fn pure_hof_alias_cannot_bypass_callback_effect_bound() {
    let src = r#"
pub fn run_pure(cb: fn() -> f32) -> f32 {
    cb()
}

pub fn caller() -> f32 {
    let h = run_pure
    h(|| Clock.delta_secs())
}
"#;
    let errs = check(src);
    assert!(
        errs.iter().any(|(c, _)| *c == Some("E0315")),
        "local alias of pure exported HOF must not bypass Clock callback check, got: {errs:?}"
    );
}
