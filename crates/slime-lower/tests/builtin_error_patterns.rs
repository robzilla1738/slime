//! Builtin errors use stable integer codes, including in nested patterns.
use slime_cranelift::{JitOptions, LiveSession};
use slime_hir::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

fn check(source: &str, expected: i32) {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("errors", source, BuildProfile::Dev, width)
            .unwrap_or_else(|d| panic!("lower builtin error match: {d:?}"));
        verify_all(&mut module).expect("verify error match control flow");
        let mut vm = Vm::new(&module);
        assert_eq!(vm.call_by_name("probe", vec![]), Ok(Value::I32(expected)));
        if width == PointerWidth::W64 {
            let mut jit = LiveSession::new(module, JitOptions::default().with_verify(true))
                .expect("build checked native session");
            assert_eq!(
                jit.call_by_name("probe", vec![]).expect("execute probe"),
                Value::I32(expected)
            );
        }
    }
}

#[test]
fn comparison_control() {
    check(
        "pub fn probe() -> i32 { if IoError.TimedOut == IoError.LimitExceeded { 1 } else { 42 } }",
        42,
    );
}

#[test]
fn qualified_nested_io_patterns_follow_successful_tag() {
    check(
        r#"
fn severity(result: Result<i32, IoError>) -> i32 {
    match result {
        Err(IoError.TimedOut) => 3i32,
        Err(IoError.LimitExceeded) => 2i32,
        Err(_) => 1i32,
        Ok(_) => 0i32,
    }
}
pub fn probe() -> i32 {
    severity(Err(IoError.TimedOut)) * 1000i32 +
    severity(Err(IoError.LimitExceeded)) * 100i32 +
    severity(Err(IoError.Cancelled)) * 10i32 + severity(Ok(11i32))
}
"#,
        3210,
    );
}

#[test]
fn db_and_io_differ_for_the_same_name() {
    check(
        r#"
fn classify(pair: (IoError, DbError)) -> i32 {
    match pair {
        (IoError.TimedOut, DbError.TimedOut) => 5i32,
        (_, DbError.PermissionDenied) => 2i32,
        (IoError.Other, _) => 1i32,
        _ => 0i32,
    }
}
pub fn probe() -> i32 {
    classify((IoError.TimedOut, DbError.TimedOut)) * 1000i32 +
    classify((IoError.PathEscape, DbError.PermissionDenied)) * 100i32 +
    classify((IoError.Other, DbError.InvalidSql)) * 10i32 +
    classify((IoError.PathEscape, DbError.InvalidSql))
}
"#,
        5210,
    );
}
