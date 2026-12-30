//! Independent adversarial checker tests for S01 (`s01-reviewer`).

use slime_check::check_module;
use slime_diagnostics::{Diagnostic, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_errors(src: &str) -> Vec<Diagnostic> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("s01_review_adversarial.slime", src);
    let parsed = parse(file, src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors in:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected HIR errors in:\n{src}\n{:?}",
        hir.diagnostics
    );
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn assert_rejected_naming(src: &str, expected_code: &str, needle: &str, label: &str) {
    let errs = check_errors(src);
    assert!(
        errs.iter()
            .any(|d| d.code.is_some_and(|c| c.as_str() == expected_code) && d.message.contains(needle)),
        "{label}: expected {expected_code} containing `{needle}` in:\n{src}\ngot: {errs:?}"
    );
}

#[test]
fn provider_in_assign_stmt_with_par_for_is_checked() {
    let assign_par_for = r#"
@!trusted
struct BadProvider { keep: i32, blocker: Ptr<i32> }
fn need() -> f32 uses { Clock } { Clock.delta_secs() }
fn f(p: BadProvider) -> i64 {
    let mut total = 0i64
    with { Clock: p } {
        total = par for i in 0usize..4usize { let _ = need(); i.to_i64() }
    }
    total
}
"#;
    assert_rejected_naming(
        assign_par_for,
        "E0425",
        "blocker",
        "provider checked on assignment containing par for",
    );
}

#[test]
fn provider_in_assign_stmt_with_tasks_is_checked() {
    let assign_tasks = r#"
@!trusted
struct BadProvider { keep: i32, blocker: Ptr<i32> }
fn need() -> f32 uses { Clock } { Clock.delta_secs() }
fn f(p: BadProvider) -> i32 {
    let mut out = 0i32
    with { Clock: p } {
        out = {
            tasks { spawn { let _ = need() } }
            1i32
        }
    }
    out
}
"#;
    assert_rejected_naming(
        assign_tasks,
        "E0425",
        "blocker",
        "provider checked on assignment containing tasks",
    );
}

#[test]
fn provider_in_let_else_with_tasks_is_checked() {
    let let_else_tasks = r#"
@!trusted
struct BadProvider { keep: i32, blocker: Ptr<i32> }
fn need() -> f32 uses { Clock } { Clock.delta_secs() }
fn f(p: BadProvider, opt: Option<i32>) -> i32 {
    with { Clock: p } {
        let Some(v) = opt else {
            tasks { spawn { let _ = need() } }
            return 0i32
        }
        v
    }
}
"#;
    assert_rejected_naming(
        let_else_tasks,
        "E0425",
        "blocker",
        "provider checked on let-else branch containing tasks",
    );
}

#[test]
fn file_directly_in_par_for_is_rejected() {
    let file_in_par_for = r#"
fn f(file: File) {
    par for _i in 0usize..4usize {
        let _x = file
    }
}
"#;
    let errs = check_errors(file_in_par_for);
    assert!(
        errs.iter()
            .any(|d| matches!(d.code.map(|c| c.as_str()), Some("E0422" | "E0423" | "E0425"))),
        "File directly captured in par for must be rejected (File is not Sync!): got {errs:?}"
    );
}

#[test]
fn wrapped_file_in_par_for_is_rejected() {
    let wrapped_file_in_par_for = r#"
struct Holder { keep: i32, fhandle: File }
fn f(h: Holder) {
    par for _i in 0usize..4usize {
        let _x = h.keep
    }
}
"#;
    assert_rejected_naming(
        wrapped_file_in_par_for,
        "E0422",
        "fhandle",
        "struct wrapping File in par for must be rejected naming fhandle",
    );
}

#[test]
fn wrapped_file_shared_across_spawns_is_rejected() {
    let wrapped_file_in_spawn = r#"
struct Holder { keep: i32, fhandle: File }
@on_cancel
fn f(h: Holder) {
    tasks {
        spawn { let _x = h.keep }
        spawn { let _y = h.keep }
    }
}
"#;
    assert_rejected_naming(
        wrapped_file_in_spawn,
        "E0422",
        "fhandle",
        "struct wrapping non-Sync File shared by two spawns must be rejected naming fhandle",
    );
}

#[test]
fn three_level_nested_chan_send_and_enum_lock_name_blocking_field() {
    let three_level_chan = r#"
@!trusted
struct Leaf { ok: i32, blocker: Ptr<i32> }
struct Mid { pad: i32, inner: Leaf }
struct Top { tag: i32, mid: Mid }
fn f(ch: Chan<Top>, take top: Top) {
    let _ = ch.send(take top)
}
"#;
    let errs = check_errors(three_level_chan);
    assert!(
        errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0425")
            && d.message.contains("mid")
            && d.message.contains("inner")
            && d.message.contains("blocker")),
        "3-level Chan.send refusal should name mid/inner/blocker, got: {errs:?}"
    );

    let enum_struct_variant_lock = r#"
enum Msg { Empty, Payload { ok: i32, bad_field: FnMut(i32) -> i32 } }
fn f(lk: Lock<Msg>) {
    let _ = lk.with(|mut _m| 0i64)
}
"#;
    let errs2 = check_errors(enum_struct_variant_lock);
    assert!(
        errs2.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0425")
            && d.message.contains("Payload")
            && d.message.contains("bad_field")),
        "enum struct variant in Lock.with should name Payload and bad_field, got: {errs2:?}"
    );
}

#[test]
fn shared_nested_ptr_and_atomic_reassignment_are_rejected() {
    let shared_nested_ptr = r#"
@!trusted
struct Wrap { keep: i32, bad: Ptr<i32> }
fn f(w: Wrap) {
    let sh = Shared.new(take w)
    tasks {
        spawn { let _ = sh.get().keep }
    }
}
"#;
    assert_rejected_naming(
        shared_nested_ptr,
        "E0422",
        "bad",
        "Shared<Wrap> in spawn must name blocking field bad",
    );

    let reassign_atomic = r#"
fn f() {
    let mut a = AtomicU64.new(0u64)
    tasks {
        spawn { let _v = a.load() }
        a = AtomicU64.new(1u64)
    }
}
"#;
    let errs3 = check_errors(reassign_atomic);
    assert!(
        errs3.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0421")),
        "reassigning captured AtomicU64 binding must remain E0421, got: {errs3:?}"
    );
}

#[test]
fn tasks_zero_limit_with_suffix_and_gpu_buf_in_par_for_are_rejected() {
    for limit_expr in ["0", "0u32", "0_u32", "0usize"] {
        let src = format!(
            r#"
fn f() {{
    tasks(max: {limit_expr}) {{
        spawn {{ let _a = 1i32 }}
    }}
}}
"#
        );
        let errs = check_errors(&src);
        assert!(
            errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0424")),
            "tasks(max: {limit_expr}) must be rejected with E0424, got: {errs:?}"
        );
    }

    let gpu_par_for = r#"
fn f(buf: gpu_buf<f32>) -> i32 {
    let mut s = 0i32
    s = par for i in 0usize..4usize { i.to_i32() }
    s
}
"#;
    let errs = check_errors(gpu_par_for);
    assert!(
        errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0331")),
        "par for inside fn holding gpu_buf<f32> must fail with E0331, got: {errs:?}"
    );
}
