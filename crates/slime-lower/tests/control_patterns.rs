//! Pattern control flow, divergence and typed loop exits.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
fn step(i: u32) -> Option<u32> {
    if i > 0u32 { Some(i - 1u32) } else { None }
}
fn classify(i: u32) -> u32 {
    match i { ..=4u32 => 1u32, 5u32.. => 2u32 }
}
pub fn count(i: u32) -> u32 {
    let Some(start) = step(i) else { return 42u32; }
    let mut n = start
    let mut total = 0u32
    while let Some(next) = step(n) {
        n = next
        if n == 1u32 { continue }
        total += classify(n)
    }
    let delta = loop {
        let inner = loop { break 3u32 }
        if i == 1u32 { break inner + 1u32 }
        break inner
    }
    assert(delta >= 3u32, "delta")
    total + delta
}
pub fn exit() -> u32 {
    let mut n = 0u32
    loop {
        n += 1u32
        if n > 1u32 { return n }
    }
}
"#;

#[test]
fn patterns_bind_once_and_loop_exits_produce_values() {
    let formatted = slime_syntax::format_source(SOURCE).expect("format");
    assert_eq!(
        slime_syntax::format_source(&formatted).expect("reparse"),
        formatted
    );
    let mut mir = compile_to_mir("patterns", &formatted).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for (input, expected) in [(0, 42), (1, 4), (3, 4), (8, 11)] {
        let args = vec![Value::U32(input)];
        assert_eq!(
            vm.call_by_name("count", args.clone()),
            Ok(Value::U32(expected))
        );
        assert_eq!(
            jit.call_by_name("count", args).expect("run"),
            Value::U32(expected)
        );
    }
    assert_eq!(vm.call_by_name("exit", vec![]), Ok(Value::U32(2)));
    assert_eq!(
        jit.call_by_name("exit", vec![]).expect("run"),
        Value::U32(2)
    );
}

#[test]
fn reject_mismatched_exits_and_fallthrough_bindings() {
    for (body, code) in [
        ("let Some(x) = Some(1u32) else { 1u32 }", "E0314"),
        (
            "let r = loop { if true { break 1u32 }; break false }",
            "E0301",
        ),
        ("while true { break 1u32 }", "E0314"),
        ("assert(true, 1u32)", "E0301"),
    ] {
        let diagnostics = compile_source(&format!("fn bad() {{ {body} }}")).expect_err(body);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code.is_some_and(|c| c.as_str() == code)),
            "{body}: {diagnostics:?}"
        );
    }
}

#[test]
fn irrefutable_patterns_bind_projections_without_consuming_whole_values() {
    let source = r#"
struct Owned { n: u32 }
enum Wrap { One(u32) }
enum Choice { Left(u32, bool), Right(bool, u32) }

fn extract(choice: Choice) -> u32 {
    let .Left(x, _) | .Right(_, x) = choice
    x
}

fn inspect(o: Option<(Owned, u32)>) -> u32 {
    match o { Some(pair @ (_, n)) => pair.0.n + n, None => 0u32 }
}

fn main() -> u32 {
    let pair @ (_, n) = (Owned { n: 5u32 }, 6u32)
    let Wrap.One(a) = Wrap.One(7u32)
    let .One(b) = Wrap.One(8u32)
    let (x, y) = (Owned { n: 9u32 }, Owned { n: 10u32 })
    let left = extract(Choice.Left(11u32, true))
    let right = extract(Choice.Right(false, 12u32))
    let nested = inspect(Some((Owned { n: 13u32 }, 14u32)))
    pair.0.n + n + a + b + x.n + y.n + left + 100u32 * right + nested
}
"#;
    let mut mir = compile_to_mir("bindings", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let expected = Value::U32(1283);
    assert_eq!(
        Vm::new(&mir).call_by_name("main", vec![]),
        Ok(expected.clone())
    );
    let mut jit = LiveSession::new(mir, JitOptions::default()).expect("jit");
    assert_eq!(jit.call_by_name("main", vec![]).expect("run"), expected);
}

#[test]
fn plain_let_rejects_partial_coverage_and_duplicate_ownership_before_lowering() {
    for (pattern, value, message) in [
        ("Choice.Left(x)", "Choice.Left(7u32)", "refutable binding"),
        ("p @ (x, _)", "(Owned { n: 3u32 }, 1u32)", "non-Copy field"),
    ] {
        let src = format!(
            "struct Owned {{ n: u32 }}\nenum Choice {{ Left(u32), Right }}\nfn bad() {{ let {pattern} = {value} }}"
        );
        let diagnostics = compile_source(&src).expect_err(pattern);
        assert!(
            diagnostics.iter().any(|d| d.message.contains(message)),
            "{diagnostics:?}"
        );
    }
}
