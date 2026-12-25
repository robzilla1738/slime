//! Focused parser, precedence, error-recovery, and fuzz-style panic-freedom tests.

use slime_diagnostics::{render_diagnostics_json, FileId, SourceMap};
use slime_syntax::ast::{BinaryOp, ExprKind, ItemKind, ParamMode, StmtKind, TypeKind};
use slime_syntax::{format_module, format_source, lex, parse};

fn assert_clean_roundtrip(src: &str) {
    let mut sm = SourceMap::new();
    let f1 = sm.add_file("test.slime", src);
    let p1 = parse(f1, src);
    assert!(
        p1.diagnostics.is_empty(),
        "expected zero diagnostics for:\n{src}\ngot:\n{}",
        slime_diagnostics::render_diagnostics_human(
            p1.diagnostics.as_slice(),
            &sm,
            slime_diagnostics::RenderConfig::default(),
        )
    );
    let fmt1 = format_module(&p1.module);
    let f2 = sm.add_file("fmt1.slime", &fmt1);
    let p2 = parse(f2, &fmt1);
    assert!(
        p2.diagnostics.is_empty(),
        "formatted output failed to re-parse:\n{fmt1}\ndiagnostics: {:?}",
        p2.diagnostics
    );
    let fmt2 = format_module(&p2.module);
    assert_eq!(fmt1, fmt2, "formatter is not idempotent for:\n{src}");
}

#[test]
fn parses_all_top_level_items_and_attributes() {
    let src = r##"
//! Module doc comment
@!feature(gpu)

use std.math.{vec2, vec4}
use std.prelude.*
mod helpers

const MAX_ITEMS: u32 = 1024
type FloatPair = (f32, f32)

/// Particle record
@copy
@derive(Debug, Eq)
struct Particle {
    pos: vec2,
    vel: vec2 = vec2(0.0, 0.0),
    life: f32 where self >= 0.0 = 1.0,
}

enum InputEvent {
    Space,
    Move(f32, f32),
    Resize { width: u32, height: u32 },
}

trait Stepper {
    fn step(mut self, dt: f32)
}

impl Stepper for Particle {
    fn step(mut self, dt: f32) {
        self.pos += self.vel * dt
        self.life -= dt
    }
}

capability Clock {
    fn delta_secs() -> f32
}

extern "c" fn sinf(x: f32) -> f32

@gpu(vertex)
@budget(frame_ms <= 8.0)
fn vert(p: Particle, @uniform cam: Camera, @builtin(vertex_index) vi: u32) -> @location(0) vec4 {
    let quad = [vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0)][vi]
    let pos = cam.view_proj * vec4(p.pos + quad * 4.0, 0.0, 1.0)
    (pos, p.color)
}

@no_alloc
fn filter_items(items: [i32], pred: fn(mut i32) -> bool) -> Result<Option<Vec<i32>>, String> uses { Clock } where items: Sized {
    let _dt = Clock.delta_secs()
    let raw = r#"hello "world"\n"#
    let _ = raw
    Ok(None)
}

test "capability with and match" {
    with { Clock.Fixed(dt: 1.0 / 60.0), Input.Scripted([0 => .Space]), Gpu.Null } {
        let mut x = 0
        for i in 0..=10 {
            x += i
        }
        let label = match x {
            0 => .Zero
            1..=5 | -3..=-1 => .Small
            n if n > 10 => .Large
            _ => .Other
        }
        assert label == .Large, "expected large"
    }
}
"##;
    assert_clean_roundtrip(src);
}

#[test]
fn parses_nested_generics_and_fn_type_modes() {
    let src = r#"
fn complex(
    a: Result<Option<Vec<i32>>, String>,
    cb: fn(Id<i32>, mut i32, take String) -> bool,
    fixed: [f32; 4],
) -> Vec<Option<i32>> {
    let y = parse.<i32>("42")?
    let z = a.unwrap_or.<Option<Vec<i32>>>(None)
    let _ = (y, z, cb, fixed)
    Vec.new()
}
"#;
    assert_clean_roundtrip(src);
    let parsed = parse(FileId(0), src);
    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!("expected fn");
    };
    let Some(TypeKind::Fn { params, .. }) = f.params[1].ty.as_ref().map(|t| &t.kind) else {
        panic!("expected fn type");
    };
    assert_eq!(params[0].mode, ParamMode::Read);
    assert_eq!(params[1].mode, ParamMode::Mut);
    assert_eq!(params[2].mode, ParamMode::Take);
}

#[test]
fn respects_spec_operator_precedence_and_newline_rules() {
    let src = r#"
fn prec() {
    let a = 1 + 2 * 3
    let b = 1 << 2 & 3 | 4
    let c = 0..10 == 0..10
    let d = true || false && true
    let e = items
        .filter(|x| x > 0)
        .map(|| 1)
    let f = (vec4(1.0, 2.0, 3.0, 4.0))
    (f, e, a, b, c, d)
}
"#;
    assert_clean_roundtrip(src);
    let parsed = parse(FileId(0), src);
    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!("expected fn");
    };
    let body = f.body.as_ref().expect("body");
    // 1 + (2 * 3)
    let StmtKind::Let { init, .. } = &body.stmts[0].kind else {
        panic!("expected let");
    };
    assert!(matches!(
        &init.kind,
        ExprKind::Binary { op: BinaryOp::Add, rhs, .. }
            if matches!(rhs.kind, ExprKind::Binary { op: BinaryOp::Mul, .. })
    ));
    // ((1 << 2) & 3) | 4
    let StmtKind::Let { init, .. } = &body.stmts[1].kind else {
        panic!("expected let");
    };
    assert!(matches!(&init.kind, ExprKind::Binary { op: BinaryOp::BitOr, .. }));
    // (0..10) == (0..10)
    let StmtKind::Let { init, .. } = &body.stmts[2].kind else {
        panic!("expected let");
    };
    assert!(matches!(
        &init.kind,
        ExprKind::Binary { op: BinaryOp::Eq, lhs, rhs }
            if matches!(lhs.kind, ExprKind::Range { .. }) && matches!(rhs.kind, ExprKind::Range { .. })
    ));
    // true || (false && true)
    let StmtKind::Let { init, .. } = &body.stmts[3].kind else {
        panic!("expected let");
    };
    assert!(matches!(
        &init.kind,
        ExprKind::Binary { op: BinaryOp::Or, rhs, .. }
            if matches!(rhs.kind, ExprKind::Binary { op: BinaryOp::And, .. })
    ));
    // Trailing tuple expression `(f, e, a, b, c, d)` is NOT parsed as a call on `vec4(...)`.
    assert!(matches!(
        body.tail.as_ref().map(|e| &e.kind),
        Some(ExprKind::Tuple(_))
    ));
}

#[test]
fn recovers_and_reports_multiple_syntax_errors() {
    let broken = r#"
fn bad_one( {
    let x = 1 +
    let y = foo::bar()
}

struct Good {
    x: i32,
}

fn bad_two() {
    let ok = a == b == c
    let r = 0..5..10
    let z = @
}
"#;
    let mut sm = SourceMap::new();
    let fid = sm.add_file("broken.slime", broken);
    let parsed = parse(fid, broken);
    assert!(
        parsed.diagnostics.error_count() >= 4,
        "expected multiple recovered errors, got {}",
        parsed.diagnostics.error_count()
    );
    // Ensure valid struct between broken functions was still recovered!
    assert!(
        parsed
            .module
            .items
            .iter()
            .any(|i| matches!(&i.kind, ItemKind::Struct(s) if s.name.name == "Good")),
        "expected recovery to parse `struct Good`"
    );
    let json = render_diagnostics_json(parsed.diagnostics.as_slice(), &sm);
    assert!(json.contains("\"code\":\"E0008\""));
    assert!(json.contains("\"code\":\"E0108\""));
}

#[test]
fn fuzz_corpus_never_panics_or_loops() {
    let samples = [
        "",
        " ",
        "/**/",
        "/* /* /*",
        "\"unterminated",
        "r###\"unterminated",
        "fn",
        "fn ()",
        "fn f(a: ) -> { }",
        "struct { }",
        "enum { , , , }",
        "impl for {}",
        "match { => => }",
        "for in { }",
        "with { } { }",
        "let = ;",
        "a + * / % -",
        "<<<< >>>>",
        "Vec<Vec<Vec<Vec<Vec<i32>>>>>",
        "...",
        "..=..=",
        "|| || || 1",
        "| | |",
        ". . .",
        "@@@(a <= )",
        "trait { fn () }",
        "capability { const x: i32 = 1 }",
        "extern",
        "test 123 { }",
        "use a..b.{,,,}",
        "\"\\x\" \"\\u{}\" \"\\q\"",
    ];
    for s in samples {
        let _ = lex(FileId(0), s);
        let res = parse(FileId(0), s);
        let _ = format_module(&res.module);
    }

    // Regressions for malformed newline-separated bodies (must terminate with diagnostics).
    let hang_regressions = [
        "enum E {\n  Self\n}",
        "struct S {\n  Self\n}",
        "fn f() { with {\n  =>\n} {} }",
        "fn f() { match x {\n  =>\n} }",
        "fn f() { let S {\n  Self\n} = x }",
        "fn f() { S {\n  Self\n} }",
        "struct for for where break ( true enum Self > < extern >= type pub ( // c\n Self ",
        "<= >= && continue ; - 0 ~ mut type < == while , == @! , test = \n>> { // c\ncapability continue ",
    ];
    for src in hang_regressions {
        let res = parse(FileId(0), src);
        assert!(res.diagnostics.has_errors(), "expected error for: {src:?}");
        let _ = format_module(&res.module);
    }

    // Deep nesting guard must terminate cleanly with E0199 instead of overflowing stack.
    let deep = format!("fn f() {{ {}1{} }}", "(".repeat(400), ")".repeat(400));
    let res = parse(FileId(0), &deep);
    assert!(res.diagnostics.has_errors());
    assert!(res
        .diagnostics
        .as_slice()
        .iter()
        .any(|d| d.code.map(|c| c.as_str()) == Some("E0199")));
    assert!(format_source("fn ok() -> i32 { 42 }").is_ok());
}

#[test]
fn token_soup_fuzz_2500_inputs_terminates_without_panicking() {
    const TOKENS: &[&str] = &[
        "fn", "struct", "enum", "trait", "impl", "capability", "mod", "use", "pub", "let", "mut",
        "take", "const", "type", "extern", "test", "if", "else", "match", "for", "in", "while",
        "loop", "break", "continue", "return", "assert", "where", "uses", "with", "self",
        "Self", "true", "false", "x", "Foo", "_", "(", ")", "{", "}", "[", "]", "<", ">", "<<",
        ">>", "<=", ">=", "==", "!=", "=", "+=", ".", "..", "..=", ",", ";", ":", "::", "->", "=>",
        "@", "@!", "?", "+", "-", "*", "/", "%", "!", "~", "&", "&&", "|", "||", "^", "0", "1.5f32",
        "0xff", "\"s\"", "r#\"raw\"#", "'a'", "\n", "// c\n", "/* c */",
    ];
    let mut state: u64 = 0x51a3_e001_c0de_cafe;
    let mut next_u64 = || -> u64 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..2500 {
        let len = (next_u64() % 28) as usize;
        let mut src = String::new();
        for _ in 0..len {
            let tok = TOKENS[(next_u64() as usize) % TOKENS.len()];
            src.push_str(tok);
            if !tok.ends_with('\n') {
                src.push(' ');
            }
        }
        let res = parse(FileId(0), &src);
        let _ = format_module(&res.module);
    }
}

#[test]
fn reserved_words_are_located_at_the_binding() {
    let legacy_repro = include_str!("../../../apps/apex_vela/notes/repros/reserved_needs.slime");
    assert!(
        !parse(FileId(0), legacy_repro).diagnostics.has_errors(),
        "`needs` is now a valid identifier"
    );
    let uses_src = "pub fn stop(speed: f32) -> f32 {\n    let uses = speed * 0.5\n    uses\n}\n";
    for (source, word, offset) in [
        (uses_src, "uses", uses_src.find("let uses").expect("uses binding") + 4),
        ("fn f(with: i32) {}", "with", "fn f(".len()),
        ("fn f(mut where: i32) {}", "where", "fn f(mut ".len()),
    ] {
        let parsed = parse(FileId(0), source);
        let diag = &parsed.diagnostics.as_slice()[0];
        assert_eq!(diag.message, format!("`{word}` is a reserved word"));
        let span = diag.primary_span().expect("offending token");
        assert_eq!(&source[span.start as usize..span.end as usize], word);
        assert_eq!(span.start as usize, offset);
    }
    assert_clean_roundtrip("fn draw() uses { Gpu } {}");
}

#[test]
fn disambiguates_newline_enum_shorthand_from_postfix_chaining() {
    use slime_syntax::ast::{ExprKind, ItemKind, StmtKind};
    use slime_syntax::{parse_with_edition, Edition};

    assert_eq!(Edition::default(), Edition::V04);
    assert_eq!(Edition::parse("0.4"), Ok(Edition::V04));
    assert_eq!(Edition::parse("0.5"), Ok(Edition::V05));
    assert!(Edition::parse("0.9").is_err());
    assert_eq!(Edition::V05.to_string(), "0.5");

    let src = "fn f() -> Color {\n    let x = 1\n    .Red\n}\nfn g(cond: bool) -> Opt {\n    if cond {\n        return\n        .Some(1)\n    }\n    .None\n}\n";
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected diagnostics: {:?}",
        parsed.diagnostics
    );

    let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
        panic!("expected fn f");
    };
    let body = f.body.as_ref().expect("fn f body");
    assert_eq!(body.stmts.len(), 1, "expected `let x = 1` as separate stmt");
    assert!(matches!(
        body.tail.as_deref().map(|e| &e.kind),
        Some(ExprKind::EnumShorthand { name, args: None }) if name.name == "Red"
    ));

    let ItemKind::Fn(g) = &parsed.module.items[1].kind else {
        panic!("expected fn g");
    };
    let gbody = g.body.as_ref().expect("fn g body");
    assert!(matches!(
        gbody.tail.as_deref().map(|e| &e.kind),
        Some(ExprKind::EnumShorthand { name, args: None }) if name.name == "None"
    ));
    let StmtKind::Expr { expr: if_expr, .. } = &gbody.stmts[0].kind else {
        panic!("expected if stmt");
    };
    let ExprKind::If { then_branch, .. } = &if_expr.kind else {
        panic!("expected if expr");
    };
    assert_eq!(then_branch.stmts.len(), 1, "expected bare `return` stmt");
    assert!(matches!(
        then_branch.tail.as_deref().map(|e| &e.kind),
        Some(ExprKind::EnumShorthand { name, args: Some(a) }) if name.name == "Some" && a.len() == 1
    ));

    // Lowercase field/method calls and tuple indices still chain across newlines.
    let chain = "fn h(x: S) -> i32 {\n    x\n        .inner()\n        .0\n}\n";
    let parsed_chain = parse(FileId(0), chain);
    assert!(!parsed_chain.diagnostics.has_errors(), "{:?}", parsed_chain.diagnostics);
    let ItemKind::Fn(h) = &parsed_chain.module.items[0].kind else {
        panic!("expected fn h");
    };
    let hbody = h.body.as_ref().expect("fn h body");
    assert!(hbody.stmts.is_empty(), "lowercase chain must stay one expression");
    assert!(matches!(
        hbody.tail.as_deref().map(|e| &e.kind),
        Some(ExprKind::Field { field, .. }) if field.name == "0"
    ));

    // Same-line `.Variant` stays postfix.
    let same_line = "fn k() -> Color { Color.Red }\n";
    let parsed_same = parse(FileId(0), same_line);
    assert!(!parsed_same.diagnostics.has_errors(), "{:?}", parsed_same.diagnostics);
    let ItemKind::Fn(k) = &parsed_same.module.items[0].kind else {
        panic!("expected fn k");
    };
    assert!(matches!(
        k.body.as_ref().expect("k body").tail.as_deref().map(|e| &e.kind),
        Some(ExprKind::Field { field, .. }) if field.name == "Red"
    ));
}

#[test]
fn parses_and_roundtrips_view_types_and_contextual_from_clauses() {
    assert_clean_roundtrip("fn trim(s: str) -> str { s }");
    assert_clean_roundtrip("fn longer(a: str, b: str) -> str from a, b { a }");
    assert_clean_roundtrip("fn get(self, key: str) -> Option<view User> from self { None }");
    assert_clean_roundtrip("fn get_mut(mut self, key: str) -> Result<mut User, String> from self { Err(\"x\") }");
    assert_clean_roundtrip("fn split(mut a: User, b: User) -> (mut User, view [u8]) from a, b { (a, b) }");
    assert_clean_roundtrip("trait Store { fn lookup(self, key: str) -> Option<view User> from self }");

    // Contextual `from` and `view` must remain valid ordinary identifiers and method calls.
    assert_clean_roundtrip("fn from(x: i32) -> i32 { let view = String.from(\"alice\")\nx }");
    assert_clean_roundtrip("struct View { view: i32 }");
}
