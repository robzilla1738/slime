//! A shorthand key needs a runtime value as well as a checked type.
use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::{ConstValue, Operand, Statement};

#[test]
fn input_event_codes_remain_distinct_in_mir() {
    let mut module = compile_to_mir(
        "input_keys",
        r#"
pub fn probe() -> bool uses { Input } {
    Input.held(.KeyZ) || Input.pressed(.Tab) || Input.released(.Left)
}
"#,
    )
    .expect("valid input shorthand in a library");
    verify_mir(&mut module).expect("valid input MIR");
    let mut calls = module
        .functions
        .iter()
        .flat_map(|f| &f.blocks)
        .flat_map(|block| &block.stmts)
        .filter_map(|s| match s {
            Statement::CapabilityCall {
                cap, method, args, ..
            } if cap == "Input" => Some((method.as_str(), args)),
            _ => None,
        })
        .collect::<Vec<_>>();
    calls.sort_by_key(|(method, _)| *method);
    assert_eq!(calls.len(), 3);
    for ((method, args), (expected, key)) in
        calls
            .iter()
            .zip([("held", 14), ("pressed", 3), ("released", 6)])
    {
        assert_eq!(*method, expected);
        assert_eq!(
            args.as_slice(),
            &[Operand::Const(ConstValue::U32(key))],
            "{calls:?}"
        );
    }
}

#[test]
fn implicit_key_context_does_not_escape_input_argument() {
    for src in [
        "fn miss() -> bool uses { Input } { Input.held(.Unknown) }",
        "fn miss() -> bool uses { Input } { Input.pressed(.KeyQ) }",
        "fn miss() -> bool uses { Input } { Input.released(.KeyZ(1u32)) }",
        "fn miss() -> u16 uses { Input } { let _ = Input.pressed(.Enter); .Space }",
        "fn accept(n: u16) {} fn miss() uses { Input } { accept(.Backspace) }",
    ] {
        let diagnostics = compile_to_mir("key_scope", src).expect_err("invalid shorthand");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.as_ref().is_some_and(|c| c.as_str() == "E0305")),
            "{src} gave {diagnostics:?}"
        );
    }
}
