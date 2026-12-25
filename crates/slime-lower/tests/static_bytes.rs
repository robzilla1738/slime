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
    // T05: returning a caller-borrowed slice is valid when declared via return-loan bitmask.
    let mut ok_mir =
        compile_to_mir("escape_ok", "pub fn forward(xs: [u32]) -> [u32] { xs }").expect("lower");
    assert_eq!(ok_mir.functions[0].return_loan_shared_mask, 1);
    verify_all(&mut ok_mir).expect("declared caller loan verifies");

    // Returning a local array slice is still rejected at check time.
    let errs = compile_to_mir("escape_local", "pub fn bad() -> [u32] { let xs = [1u32, 2u32]; xs }")
        .expect_err("local slice cannot escape");
    assert!(errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0409")), "{errs:?}");

    // At MIR level, stripping the loan mask must still fail with E_BORROW_ESCAPE.
    ok_mir.functions[0].return_loan_shared_mask = 0;
    let diagnostics = verify_all(&mut ok_mir).expect_err("undeclared parameter loan escapes");
    assert!(diagnostics.iter().any(|d| d.code == "E_BORROW_ESCAPE"));
}
