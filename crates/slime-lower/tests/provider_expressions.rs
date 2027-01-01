//! Test and function lowering must preserve the same lexical providers.
use slime_lower::compile_to_mir;

#[test]
fn expression_positions_preserve_local_providers() {
    let source = include_str!("provider_expressions.slime");
    let mir = compile_to_mir("providers", source).expect("lower providers in expression positions");
    assert_eq!(mir.test_roots.len(), 4);
    for id in mir.test_roots {
        let test = &mir.functions[id.index()];
        assert!(test.needs.contains("Batch"), "{}", test.name);
        assert!(!test.needs.contains("Fs"));
    }
}

#[test]
fn providers_do_not_authorize_siblings() {
    let source = r#"
capability Batch {}
struct Permit {}
fn work(x:u64)->u64 uses { Batch } { x+1u64 }
test "sibling" {
    let pool = Permit {}
    let first = with { Batch:pool } { work(3u64) }
    assert work(first) == 5u64
}
"#;
    let errors = compile_to_mir("sibling", source).expect_err("reject an unprovided call");
    assert!(
        errors
            .iter()
            .any(|d| d.code.is_some_and(|code| code.as_str() == "E0315")),
        "{errors:?}"
    );
}

#[test]
fn a_fixed_test_clock_is_not_a_host_requirement() {
    let src = r#"
fn tick() -> f32 uses { Clock } { Clock.delta_secs() }
test "clock" {
    let value = with { Clock.Fixed(0.5f32) } { tick() }
    assert value == 0.5f32
}
"#;
    let mir = compile_to_mir("clock", src).expect("lower a fixed clock");
    assert_eq!(mir.test_roots.len(), 1);
    assert!(
        !mir.functions[mir.test_roots.first().expect("one clock test").index()]
            .needs
            .contains("Clock")
    );
}
