//! Counterexample snippets must execute the reported operation on the reported values.
use slime_verify::{eval::render_slime_test, lower_source, FailureKind, PointerBits, Value};

fn symbolic_overflow(source: &str) -> String {
    let program = lower_source(source, "scale", PointerBits::W64, None).expect("valid input");
    let witness = [(
        "xs".to_owned(),
        Value::SymbolicSlice {
            len: (1_u128 << 63) + 8,
            elem_ty: "u8".to_owned(),
        },
    )];
    render_slime_test(
        &program,
        &witness,
        FailureKind::Overflow,
        "overflow",
        PointerBits::W64,
    )
}

#[test]
fn symbolic_length_projects_the_executed_operation_without_a_fake_buffer() {
    let snippet = symbolic_overflow("fn scale(xs: [u8]) -> usize { (xs.len() - 7usize) * 2usize }");
    assert!(snippet.contains("9223372036854775809usize"), "{snippet}");
    assert!(
        snippet.contains(" * ") && snippet.contains("2usize"),
        "{snippet}"
    );
    assert!(snippet.contains("exceeds concrete RAM"), "{snippet}");
    assert!(
        !snippet.contains("[]") && !snippet.contains("assert true"),
        "{snippet}"
    );
}

#[test]
fn unknown_elements_and_unreachable_arithmetic_cannot_fabricate_a_replay() {
    for source in [
        "fn scale(xs: [u8]) -> usize requires xs.len() == 0usize { xs.len() * 2usize }",
        "fn scale(xs: [u8]) -> usize { if xs[0usize] == 0u8 { return xs.len() * 2usize }\n0usize }",
        "fn scale(xs: [u8]) -> usize { if xs.len() == 0usize { return xs.len() - 1usize }\n0usize }",
    ] {
        let snippet = symbolic_overflow(source);
        assert!(
            !snippet.contains("test \"") && !snippet.contains("[]"),
            "{snippet}"
        );
        assert!(snippet.contains("exceeds concrete RAM"), "{snippet}");
    }
}

#[test]
fn result_payload_is_consumed_even_when_we_expect_a_trap() {
    let source = r#"
        @linear
        struct Ticket { id: u32 }
        fn issue(n: u32) -> Result<Ticket, u32> { Ok(Ticket { id: n + 1u32 }) }
    "#;
    let program = lower_source(source, "issue", PointerBits::W64, None).expect("linear result");
    let n = Value::int(false, 32, i128::from(u32::MAX), false).expect("valid u32");
    let snippet = render_slime_test(
        &program,
        &[("n".to_owned(), n)],
        FailureKind::Overflow,
        "overflow",
        PointerBits::W64,
    );
    assert!(
        snippet.contains("match _out") && snippet.contains("Ticket { id: _ }"),
        "{snippet}"
    );
}
