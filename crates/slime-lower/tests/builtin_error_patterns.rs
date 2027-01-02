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

const SHORTHAND: &str = r#"
fn label(pair: (IoError, DbError)) -> i32 {
    match pair {
        (.TimedOut, .TimedOut) => 4i32,
        (.TimedOut, _) => 3i32,
        (_, .TimedOut) => 2i32,
        _ => 1i32,
    }
}
pub fn probe() -> i32 {
    label((IoError.TimedOut, DbError.TimedOut)) * 1000i32 +
    label((IoError.TimedOut, DbError.InvalidSql)) * 100i32 +
    label((IoError.PathEscape, DbError.TimedOut)) * 10i32 +
    label((IoError.PathEscape, DbError.InvalidSql))
}
"#;

#[test]
fn shorthand_uses_the_checked_type_of_each_tuple_field() {
    check(SHORTHAND, 4321);
}

#[test]
fn foreign_variant_cannot_match_the_same_machine_code() {
    let source = r#"
fn classify(e: IoError) -> i32 {
    match e { DbError.TimedOut => 1i32, _ => 0i32 }
}
"#;
    let Err(errors) =
        compile_to_mir_for_target("invalid", source, BuildProfile::Dev, PointerWidth::W64)
    else {
        panic!("foreign constructor accepted");
    };
    assert!(
        errors
            .iter()
            .any(|d| d.message.contains("constructor does not belong")),
        "{errors:?}"
    );
}

#[test]
fn native_and_wasm_execute_distinct_codes() {
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use std::{fs, process::Command};
    let dir = std::env::temp_dir().join(format!("slime-error-pattern-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("create probe directory");
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let module = compile_to_mir_for_target("patterns", SHORTHAND, BuildProfile::Dev, width)
            .unwrap_or_else(|d| panic!("lower shorthand patterns: {d:?}"));
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["probe".into()],
            ..Default::default()
        };
        let ir = emit_module(&module, &options)
            .expect("emit matched result")
            .llvm_ir;
        let output = if target == Target::Native {
            let c = "#include <stdio.h>\nextern int probe(void); int main(void){printf(\"%d\",probe());}";
            let binary = compile_native(&ir, &dir.join("probe"), &options, Some(c))
                .expect("link error probe");
            Command::new(binary.path)
                .output()
                .expect("run native error probe")
        } else {
            let binary = compile_wasm(&ir, &dir.join("probe.wasm"), &options)
                .expect("compile Wasm error probe");
            Command::new("node").arg("-e").arg("const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1])); console.log(new WebAssembly.Instance(m).exports.probe())").arg(binary.path).output().expect("run Wasm error probe")
        };
        assert!(
            output.status.success(),
            "{target:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "4321",
            "{target:?}"
        );
    }
}
