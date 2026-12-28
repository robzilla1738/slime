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
    let errs = compile_to_mir(
        "escape_local",
        "pub fn bad() -> [u32] { let xs = [1u32, 2u32]; xs }",
    )
    .expect_err("local slice cannot escape");
    assert!(
        errs.iter()
            .any(|d| d.code.is_some_and(|c| c.as_str() == "E0409")),
        "{errs:?}"
    );

    // At MIR level, stripping the loan mask must still fail with E_BORROW_ESCAPE.
    ok_mir.functions[0].return_loan_shared_mask = 0;
    let diagnostics = verify_all(&mut ok_mir).expect_err("undeclared parameter loan escapes");
    assert!(diagnostics.iter().any(|d| d.code == "E_BORROW_ESCAPE"));
}

#[test]
fn only_reaching_string_owners_may_escape() {
    for (body, declared, mask) in [
        ("v = b.as_str()", "b", 2),
        ("v = read(b)", "b", 2),
        ("if flag { v = b.as_str() }", "a, b", 3),
        ("if flag { v = b.as_str() } else { v = read(b) }", "b", 2),
        ("if flag { return v }\nv = b.as_str()", "a, b", 3),
        ("for i in 0usize..n { v = b.as_str() }", "a, b", 3),
        ("v = read(b)\nv = a.as_str()", "a", 1),
    ] {
        let source = format!(
            r#"fn read(s: String) -> str from s {{ s.as_str() }}
pub fn select(a: String, b: String, flag: bool, n: usize) -> str from {declared} {{
    let mut v = a.as_str()
    {body}
    v
}}"#
        );
        verify_selector_sources(&source, mask);
    }
}

#[test]
fn only_reaching_slice_owners_may_escape() {
    for (body, declared, mask) in [
        ("v = b[0..1]", "b", 2),
        ("v = b.as_slice()", "b", 2),
        ("if flag { v = b.as_slice() }", "a, b", 3),
        ("if flag { v = b[0..1] } else { v = b.as_slice() }", "b", 2),
        ("if flag { return v }\nv = b.as_slice()", "a, b", 3),
        ("for i in 0usize..n { v = b[0..1] }", "a, b", 3),
    ] {
        let source = format!(
            r#"pub fn select(a: [i32], b: [i32], flag: bool, n: usize) -> [i32] from {declared} {{
    let mut v = a[0..1]
    {body}
    v
}}"#
        );
        verify_selector_sources(&source, mask);
    }
}

fn verify_selector_sources(source: &str, mask: u64) {
    let module = compile_to_mir("origins", source).unwrap_or_else(|d| panic!("{source}: {d:?}"));
    let index = module
        .functions
        .iter()
        .position(|f| f.name == "select")
        .expect("selector");
    assert_eq!(module.functions[index].return_loan_shared_mask, mask);
    verify_all(&mut module.clone()).unwrap_or_else(|d| panic!("{source}: {d:?}"));
    for omitted in [1, 2] {
        if mask & omitted == 0 {
            continue;
        }
        let mut broken = module.clone();
        broken.functions[index].return_loan_shared_mask &= !omitted;
        let errors = verify_all(&mut broken).expect_err("missing reachable owner");
        assert!(
            errors.iter().any(|d| d.code == "E_BORROW_ESCAPE"),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn returning_a_direct_call_still_requires_its_sources() {
    let mut module = compile_to_mir(
        "forward",
        r#"
fn read(s: String) -> str from s { s.as_str() }
pub fn forward(input: String) -> str from input { read(input) }
"#,
    )
    .expect("lower forwarding call");
    verify_all(&mut module.clone()).expect("declared source");
    let forward = module
        .functions
        .iter_mut()
        .find(|f| f.name == "forward")
        .expect("forward");
    forward.return_loan_shared_mask = 0;
    let errors = verify_all(&mut module).expect_err("a direct call need not return a literal");
    assert!(errors.iter().any(|d| d.code == "E_BORROW_ESCAPE"));
}

#[test]
fn owned_text_allocates_once_for_the_complete_utf8_source() {
    for text in ["", "a", "abcd", "slime", "café 🍵", "Καλημέρα κόσμε"] {
        let source = format!(
            r#"
fn copy(input: str) -> String {{ String.from(input) }}
pub fn exercise() -> bool {{
    let a = String.from("{text}")
    let b = copy(a.as_str())
    let c = b.as_str().to_string()
    a.as_str() == "{text}" && b.as_str() == "{text}" && c.as_str() == "{text}"
}}"#
        );
        let mut module = compile_to_mir("text", &source).expect("compile text copies");
        verify_all(&mut module).expect("verify text copies");
        let mut vm = Vm::new(&module);
        assert_eq!(
            vm.call_by_name("exercise", vec![]),
            Ok(Value::Bool(true)),
            "{text}"
        );
        assert_eq!((vm.alloc_count, vm.free_count), (3, 3), "{text}");
    }
}

#[test]
fn binary_assets_do_not_relax_text_literal_validation() {
    let mut mir = compile_to_mir("text", r#"pub fn text() -> str { "hello" }"#).expect("lower");
    for stmt in mir.functions[0].blocks.iter_mut().flat_map(|b| &mut b.stmts) {
        if let Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. } = stmt {
            *bytes = vec![0xff];
        }
    }
    let diagnostics = verify_all(&mut mir).expect_err("invalid UTF-8 text must fail");
    assert!(diagnostics.iter().any(|d| d.code == "E_TYPE_MISMATCH"));
}
