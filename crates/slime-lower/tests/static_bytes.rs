//! Immutable UTF-8 literals, host result lifetimes and escape checks.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::{verify_all, Rvalue, Statement};
use slime_vm::{RefTarget, Value, Vm};

fn bytes(value: &Value) -> &[u8] {
    let Value::Slice {
        target: RefTarget::StaticBytes { bytes, .. },
        start,
        len,
    } = value
    else {
        panic!("expected a static string, got {value:?}");
    };
    &bytes[*start..*start + *len]
}

#[test]
fn returned_literals_survive_calls_and_code_replacement() {
    let source = r#"
        @no_alloc pub fn text() -> str { "héllo" }
        @no_alloc pub fn forward() -> str { let s = text(); s }
        @no_alloc pub fn empty() -> str { "" }
    "#;
    let mut mir = compile_to_mir("strings", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let initial = vm.call_by_name("forward", vec![]).expect("VM");
    assert_eq!(bytes(&initial), "héllo".as_bytes());
    assert_eq!(bytes(&vm.call_by_name("empty", vec![]).expect("VM")), b"");
    assert_eq!(vm.alloc_count, 0);
    let mut candidate = mir
        .functions
        .iter()
        .find(|f| f.name == "text")
        .expect("literal producer")
        .clone();
    for stmt in candidate.blocks.iter_mut().flat_map(|b| &mut b.stmts) {
        if let Statement::Assign {
            rvalue: Rvalue::StaticBytes(data),
            ..
        } = stmt
        {
            *data = b"replacement".to_vec();
        }
    }
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    let original = jit.call_by_name("forward", vec![]).expect("call");
    assert_eq!(original, initial);
    assert_eq!(bytes(&jit.call_by_name("empty", vec![]).expect("JIT")), b"");
    jit.hot_swap_function(candidate).expect("hot swap");
    let replaced = jit.call_by_name("forward", vec![]).expect("replacement");
    drop(jit);
    assert_eq!(bytes(&original), "héllo".as_bytes());
    assert_eq!(bytes(&replaced), b"replacement");
}

#[test]
fn never_return_storage_borrowed_from_a_caller() {
    let mut mir =
        compile_to_mir("escape", "pub fn forward(xs: [u32]) -> [u32] { xs }").expect("lower");
    let diagnostics = verify_all(&mut mir).expect_err("parameter lifetime is not static");
    assert!(diagnostics.iter().any(|d| d.code == "E_BORROW_ESCAPE"));
}
