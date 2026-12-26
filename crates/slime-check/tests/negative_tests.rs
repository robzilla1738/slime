//! Comprehensive negative test suite verifying every static safety rejection in Slime v0.1.

use slime_check::check_module;
use slime_diagnostics::{FileId, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> Vec<(Option<&'static str>, String)> {
    let mut sm = SourceMap::new();
    let fid = sm.add_file("neg.slime", src);
    let parsed = parse(fid, src);
    assert!(
        parsed.diagnostics.is_empty(),
        "negative test must be syntactically valid:\n{src}\nerrors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    hir.diagnostics
        .into_vec()
        .into_iter()
        .chain(checked.diagnostics)
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message))
        .collect()
}

fn assert_rejected_with(src: &str, code: &str, substr: &str) {
    let errs = check_src(src);
    assert!(
        errs.iter()
            .any(|(c, m)| *c == Some(code) && m.contains(substr)),
        "expected {code} containing {substr:?} for:\n{src}\ngot: {errs:?}"
    );
}

#[test]
fn rejects_duplicate_named_and_positional_call_slots() {
    for call in ["f(a: 1u32, a: 2u32)", "f(a: 1u32, 2u32)"] {
        let source = format!("fn f(a: u32, b: u32) -> u32 {{ a + b }}\nfn g() -> u32 {{ {call} }}");
        assert_rejected_with(&source, "E0309", "supplied more than once");
    }
    for call in ["P.digits(first: 1u32, first: 2u32)", "P.digits(first: 1u32, 2u32)"] {
        let source = format!(
            "struct P {{ x: u32 }}\nimpl P {{ fn digits(first: u32, second: u32 = 2u32) -> u32 {{ first * 10u32 + second }} }}\nfn g() -> u32 {{ {call} }}"
        );
        assert_rejected_with(&source, "E0309", "supplied more than once");
    }
}

#[test]
fn rejects_closure_capturing_alias_of_exclusive_range() {
    let header = r#"
fn a(mut s: [u32], f: fn(u32) -> u32) -> u32 {
    s[0usize] = 9u32
    f(1u32)
}
fn apply_inner(g: fn(u32) -> u32) -> u32 { g(2u32) }
struct Buf { data: Vec<u32> }
impl Buf {
    fn edit(mut self, f: fn(u32) -> u32) -> u32 { self.data.push(1u32); f(1u32) }
    fn edit_slice(mut self, s: [u32]) -> u32 { self.data.push(1u32); s[0usize] }
}
"#;
    for (body, substr) in [
        ("let v = m[..]; a(f: |x| x + v[0usize], s: mut m[..])", "Law of Exclusivity"),
        ("let v = m[..]; a(s: mut m[..], f: |x| x + v[0usize])", "Law of Exclusivity"),
        ("let v = m[..]; let w = v[0usize..1usize]; a(f: |x| x + w[0usize], s: mut m[..])", "Law of Exclusivity"),
        ("let v = m[..]; a(f: |x| apply_inner(|y| x + y + v[0usize]), s: mut m[..])", "Law of Exclusivity"),
        ("let v = if cond { m[..] } else { other[..] }; a(f: |x| x + v[0usize], s: mut m[..])", "Law of Exclusivity"),
        ("let p = (m[..], 1u32); a(f: |x| x + p.0[0usize], s: mut m[..])", "Law of Exclusivity"),
        ("let mut vec: Vec<u32> = Vec.new(); vec.push(1u32); let v = vec[..]; let mut s = vec.as_mut_slice(); a(f: |x| x + v[0usize], s: mut s[..])", "Law of Exclusivity"),
        ("let mut vec: Vec<u32> = Vec.new(); vec.push(1u32); let v = vec[..]; let mut s = vec.as_mut_slice(); a(f: |x| x + vec[0usize], s: mut s[..])", "Law of Exclusivity"),
        ("let mut b = Buf { data: Vec.new() }; b.data.push(1u32); let v = b.data[..]; b.edit(|x| x + v[0usize])", "Law of Exclusivity"),
        ("let mut b = Buf { data: Vec.new() }; b.data.push(1u32); let v = b.data[..]; b.edit_slice(v)", "Law of Exclusivity"),
        ("let v = m[..]; a(f: |x| { let mut acc = 0u32; for i in 0u32..v[0usize] { acc += i }; acc + x }, s: mut m[..])", "Law of Exclusivity"),
        ("match m.split_at(1usize) { Some((left, _)) => a(f: |x| x + left[0usize], s: mut m[..]), None => 0u32 }", "Law of Exclusivity"),
    ] {
        let source = format!(
            "{header}\nfn bad(cond: bool) -> u32 {{ let mut m = [1u32, 2u32]; let other = [3u32, 4u32]; {body} }}"
        );
        assert_rejected_with(&source, "E0404", substr);
    }
    assert_rejected_with(
        "struct Buf { data: Vec<u32> }\nfn f() -> u32 { let mut vec: Vec<u32> = Vec.new(); vec.push(1u32); let v = vec[..]; let b = Buf { data: vec }; v[0usize] }",
        "E0409",
        "invalidated",
    );
}

#[test]
fn rejects_invalid_default_parameter_references() {
    assert_rejected_with("fn f(a: u32 = a) -> u32 { a }", "E0301", "default");
    assert_rejected_with("fn f(a: u32 = b, b: u32 = 1u32) -> u32 { a + b }", "E0211", "cannot find value `b`");
    assert_rejected_with(
        "fn f(take a: Vec<u32>, b: Vec<u32> = a) -> usize { a.len() + b.len() }",
        "E0407",
        "move",
    );
    assert_rejected_with(
        "fn r(n: u32, m: u32 = if n == 0u32 { 0u32 } else { r(n - 1u32) }) -> u32 { m }\nfn main() -> u32 { r(0u32) }",
        "E0301",
        "cyclic default",
    );
    assert_rejected_with(
        "fn a(x: u32, y: u32 = b(x)) -> u32 { y }\nfn b(x: u32, y: u32 = a(x)) -> u32 { y }\nfn main() -> u32 { a(1u32) }",
        "E0301",
        "cyclic default",
    );
}

#[test]
fn rejects_labeled_arguments_on_callback_calls() {
    assert_rejected_with(
        "fn apply(f: fn(u32, u32) -> u32) -> u32 { f(b: 2u32, a: 1u32) }",
        "E0309",
        "do not accept named argument labels",
    );
    assert_rejected_with(
        "fn zero(mut x: u32) -> u32 { x = 0u32; 5u32 }\nfn apply(f: fn(u32, u32) -> u32) -> u32 { let mut x = 3u32; f(b: zero(mut x), a: x) }",
        "E0309",
        "do not accept named argument labels",
    );
}

#[test]
fn rejects_type_mismatch_and_invalid_numeric_mixing() {
    assert_rejected_with(
        "fn f() -> i32 { 1i32 + 1u32 }",
        "E0301",
        "type mismatch",
    );
    assert_rejected_with(
        "fn f() -> bool { 42 }",
        "E0301",
        "expected `bool`",
    );
}

#[test]
fn rejects_non_exhaustive_match_and_ignores_guarded_arms() {
    assert_rejected_with(
        "enum Color { Red, Green, Blue }\nfn f(c: Color) -> i32 { match c { .Red => 1, .Green => 2 } }",
        "E0312",
        ".Blue",
    );
    assert_rejected_with(
        "fn f(x: Option<i32>) -> i32 { match x { Some(v) if v > 0 => v, None => 0 } }",
        "E0312",
        "Some(_)",
    );
    assert_rejected_with(
        "fn f(b: bool) -> i32 { match b { true => 1 } }",
        "E0312",
        "false",
    );
}

#[test]
fn rejects_invalid_try_propagation_outside_result_or_option() {
    assert_rejected_with(
        "fn g() -> Result<i32, i32> { Ok(1) }\nfn f() -> i32 { g()? }",
        "E0313",
        "Result",
    );
    assert_rejected_with(
        "fn g() -> Option<i32> { Some(1) }\nfn f() -> Result<i32, i32> { Ok(g()?) }",
        "E0313",
        "Option",
    );
}

#[test]
fn rejects_missing_capabilities_and_io_in_step() {
    assert_rejected_with(
        "pub fn pure() -> f32 { Clock.delta_secs() }",
        "E0315",
        "requires explicit `uses { Clock }`",
    );
    assert_rejected_with(
        "@step\nfn advance() uses { Gpu } {}",
        "E0315",
        "cannot require capability `Gpu`",
    );
    assert_rejected_with(
        "fn draw() uses { Gpu } {}\n@step\nfn tick() { draw() }",
        "E0315",
        "`@step` function cannot call operation requiring capability `Gpu`",
    );
    assert!(
        check_src(
            "fn dt() -> f32 uses { Clock } { Clock.delta_secs() }\nfn run() -> f32 { with { Clock.Fixed(dt: 0.5) } { dt() } }"
        )
        .is_empty()
    );
}

#[test]
fn rejects_non_copy_and_non_world_fields_with_full_path() {
    assert_rejected_with(
        "@copy\nstruct BadCopy { name: String }",
        "E0401",
        "BadCopy",
    );
    assert_rejected_with(
        "@copy\nstruct BadTableCopy { items: table<i32> }",
        "E0401",
        "items",
    );
    assert_rejected_with(
        "struct Nested { view: [f32] }\n@world\nstruct BadWorld { nested: Nested }",
        "E0402",
        "nested.view",
    );
    assert_rejected_with(
        "@world\nstruct BadClosureWorld { cb: fn(i32) -> i32 }",
        "E0402",
        "cb",
    );
}

#[test]
fn rejects_refinement_violations_and_non_bool_predicates() {
    assert_rejected_with(
        "@copy\nstruct Particle { life: f32 where self >= 0.0 }\nfn f() -> Particle { Particle { life: -1.0 } }",
        "E0501",
        "Particle.life",
    );
    assert_rejected_with(
        "struct Bad { n: i32 where self + 1 }",
        "E0501",
        "bool",
    );
}

#[test]
fn rejects_mut_iter_remove_with_teaching_diagnostic() {
    let src = r#"
@copy
struct Particle { life: f32 }
struct Scene { particles: table<Particle> }
fn step(mut scene: Scene) {
    for id, mut p in scene.particles {
        scene.particles.remove(id)
    }
}
"#;
    let errs = check_src(src);
    assert!(
        errs.iter()
            .any(|(c, m)| *c == Some("E0403") && m.contains("Cannot call `remove`")),
        "expected E0403 teaching diagnostic, got: {errs:?}"
    );
}

#[test]
fn rejects_exclusivity_overlap_missing_call_site_mut_and_use_after_move() {
    assert_rejected_with(
        "fn swap(mut a: i32, mut b: i32) {}\nfn f() { let mut x = 1\nswap(mut x, mut x) }",
        "E0404",
        "Law of Exclusivity",
    );
    let copied_before_loan = "struct W { a: i32, b: i32 }\nfn u(mut w: W, s: i32) { w.b += s }\nfn f() { let mut w = W { a: 1, b: 2 }\nu(mut w, w.b) }";
    assert!(check_src(copied_before_loan).is_empty(), "scalar values are read before the call loan: {:?}", check_src(copied_before_loan));
    // Disjoint fields MUST be accepted!
    let disjoint = "struct W { a: i32, b: i32 }\nfn bump(mut x: i32, mut y: i32) {}\nfn f() { let mut w = W { a: 1, b: 2 }\nbump(mut w.a, mut w.b) }";
    assert!(check_src(disjoint).is_empty(), "disjoint fields must be allowed");

    assert_rejected_with(
        "fn inc(mut x: i32) { x += 1 }\nfn f() { let mut x = 0\ninc(x) }",
        "E0406",
        "write `mut` at the call site",
    );
    assert_rejected_with(
        "fn consume(take s: String) {}\nfn f() { let s = String.new()\nconsume(take s)\nconsume(take s) }",
        "E0407",
        "use of moved value `s`",
    );
}

#[test]
fn rejects_invalid_attributes_swizzles_and_duplicate_assign() {
    assert_rejected_with("@gpu(hull)\nfn s() {}", "E0201", "invalid `@gpu` stage");
    assert_rejected_with(
        "fn f() { let mut v = vec2(1.0, 2.0)\nv.xx = vec2(0.0, 0.0) }",
        "E0306",
        "duplicate components",
    );
    assert_rejected_with(
        "@gpu(compute)\n@workgroup_size(64, 1, 1)\nfn c(@builtin(global_invocation_id) gid: vec3u, @storage(read) ro: [vec2]) { ro[gid.x] = vec2(0.0, 0.0) }",
        "E0405",
        "cannot mutate immutable binding `ro`",
    );
    let _ = FileId(0);
}

#[test]
fn rejects_refutable_payloads_and_recursive_value_types() {
    // Verifier #44 repros 1-3: refutable payloads must NOT satisfy exhaustiveness.
    assert_rejected_with(
        "fn f(x: Option<bool>) -> i32 { match x { .Some(true) => 1, .None => 0 } }",
        "E0312",
        "Some(_)",
    );
    assert_rejected_with(
        "fn f(x: Result<i32, i32>) -> i32 { match x { .Ok(1) => 1, .Err(_) => 0 } }",
        "E0312",
        "Ok(_)",
    );
    assert_rejected_with(
        "enum E { A(i32), B }\nfn f(x: E) -> i32 { match x { .A(1) => 1, .B => 2 } }",
        "E0312",
        ".A",
    );
    assert_rejected_with(
        "struct S { x: i32 }\nfn f(s: S) -> i32 { match s { S { x: 0 } => 1 } }",
        "E0312",
        "_",
    );
    // Verifier #44 repros 5-6: direct recursive value structs (and mutual cycles) must be rejected.
    assert_rejected_with("@copy\nstruct R { next: R }", "E0408", "infinite size");
    assert_rejected_with("@world\nstruct W { next: W }", "E0408", "infinite size");
    assert_rejected_with("struct A { b: B }\nstruct B { a: A }", "E0408", "infinite size");
    // Verifier #50: cross-enum qualified variant pattern must not match another enum!
    assert_rejected_with(
        "enum C1 { R, G }\nenum C2 { R }\nfn f(c: C1) -> i32 { match c { C2.R => 1, .G => 2 } }",
        "E0301",
        "expected `C1`, found `C2`",
    );
    assert_rejected_with(
        "enum C1 { R, G }\nenum C2 { R }\nfn f(c: C1) -> i32 { match c { C2.R => 1, .G => 2 } }",
        "E0312",
        ".R",
    );
    // Indirection via Vec/table/Id MUST remain valid!
    let valid_indirect = "@world\nstruct Node { children: Vec<Node>, parent: Option<Id<Node>>, items: table<Node> }";
    assert!(check_src(valid_indirect).is_empty(), "indirect recursive struct must be valid: {:?}", check_src(valid_indirect));
    // Architect #87: empty tuple literal `()` must unify with `Ty::Unit`.
    let unit_ok = "enum E { Fail }\nfn f() -> Result<(), E> { Ok(()) }\nfn g() -> () { () }";
    assert!(check_src(unit_ok).is_empty(), "empty tuple `()` must have type `()`: {:?}", check_src(unit_ok));
}

#[test]
fn exclusivity_compares_index_values_across_radices() {
    let source = "fn pair(mut x: i32, mut y: i32) {}\nfn f(mut xs: [i32; 0x20]) { pair(mut xs[0x10], mut xs[16]) }";
    assert_rejected_with(source, "E0404", "overlap");
    let disjoint = source.replace("xs[16]", "xs[10]");
    assert!(check_src(&disjoint).is_empty(), "hex 10 and decimal 10 are distinct");
}

#[test]
fn pow_rejects_missing_extra_and_incompatible_operands() {
    for expr in ["pow(x)", "pow(x, x, x)", "x.pow()", "x.pow(x,x)"] {
        assert_rejected_with(
            &format!("fn f(x: f32) -> f32 {{ {expr} }}"),
            "E0309",
            "pow expects",
        );
    }
    for expr in ["pow(x, y)", "x.pow(y)", "pow(x, true)", "x.pow(true)"] {
        assert_rejected_with(
            &format!("fn f(x: f32, y: f64) -> f32 {{ {expr} }}"),
            "E0301",
            "type mismatch",
        );
    }
}

#[test]
fn scalar_math_checks_arity_and_operand_types() {
    for expr in [
        "exp()", "log(x, x)", "tan()", "atan2(x)", "step(x)", "smoothstep(x,x)",
        "x.exp(x)", "x.log(x)", "x.tan(x)", "abs(x,x)", "floor(x,x)",
        "ceil()", "x.round(x)", "x.sqrt(x)", "x.abs(x)",
    ] {
        assert_rejected_with(
            &format!("fn f(x: f32) -> f32 {{ {expr} }}"),
            "E0309",
            "expects",
        );
    }
    for expr in [
        "exp(true)", "log(false)", "tan(1u32)", "atan2(x,y)",
        "step(x,false)", "smoothstep(x,x,y)",
    ] {
        assert_rejected_with(
            &format!("fn f(x: f32, y: f64) -> f32 {{ {expr} }}"),
            "E0301",
            "type mismatch",
        );
    }
}

#[test]
fn abs_rejects_non_numbers_and_extra_integer_method_arguments() {
    assert_rejected_with("fn f() -> bool { abs(true) }", "E0301", "type mismatch");
    assert_rejected_with("fn f(x: u32) -> u32 { x.abs(x) }", "E0309", "abs expects");
}

#[test]
fn integer_methods_require_the_declared_count_and_type() {
    for expr in ["x.checked_add()", "x.checked_div(x,x)", "x.saturating_mul()",
        "x.wrapping_shr()", "x.wrapping_neg(x)", "x.wrapping_sub(x,x)"] {
        assert_rejected_with(&format!("fn f(x: i64) {{ let _ = {expr} }}"), "E0309", "expects");
    }
    for expr in ["x.checked_mul(true)", "x.checked_rem(1u64)", "x.wrapping_add(1i32)",
        "x.saturating_sub(false)", "x.wrapping_shl(x)", "x.wrapping_shr(2i32)"] {
        assert_rejected_with(&format!("fn f(x: i64) {{ let _ = {expr} }}"), "E0301", "type mismatch");
    }
}

#[test]
fn rejects_out_of_range_integer_literals_after_inference() {
    for (t, bad) in [
        ("i8", "128"), ("i8", "-129"), ("u8", "256"), ("u8", "0x1_00"),
        ("i16", "32768"), ("i16", "-32769"), ("u16", "65536"),
        ("i32", "2147483648"), ("i32", "-2147483649"), ("u32", "4294967296"),
        ("i64", "9223372036854775808"), ("i64", "-9223372036854775809"),
        ("u64", "18446744073709551616"), ("u64", "0x1_0000_0000_0000_0000"),
        ("isize", "9223372036854775808"), ("usize", "18446744073709551616"),
    ] {
        for suffix in ["", t] {
            let src = format!("fn f() -> {t} {{ {bad}{suffix} }}");
            assert_rejected_with(&src, "E0319", "out of range");
        }
    }
    for src in [
        "const LIMIT: u8 = 256",
        "fn f(x: u8 = 256) -> u8 { x }",
        "fn f(x: u8) -> bool { match x { 256 => true, _ => false, } }",
        "fn f(x: i8) -> bool { match x { -129 => true, _ => false, } }",
        "fn f() -> u8 { let n = 256\nn }",
        "fn f(x: u8) -> u8 { x.wrapping_add(256) }",
        "fn f(x: i8) -> i8 { x - 128 }",
        "fn f() -> i32 { -2147483648i32 + 2147483648i32 }",
    ] {
        assert_rejected_with(src, "E0319", "out of range");
    }
}

#[test]
fn range_bounds_match_the_element_type() {
    for src in [
        "fn f(x: u8) -> bool { match x { 0..=256 => true, _ => false, } }",
        "fn f(x: i8) -> bool { match x { -129..2 => true, _ => false, } }",
    ] {
        assert_rejected_with(src, "E0319", "out of range");
    }
    for src in [
        "fn f(x: i32) { for i in x..5u32 { } }",
        "fn f(x: u8) -> bool { match x { 0..=25u32 => true, _ => false, } }",
    ] {
        assert_rejected_with(src, "E0301", "type mismatch");
    }
}

#[test]
fn generic_ord_requires_a_total_order_at_the_call_site() {
    let less = "fn less<T: Ord>(a: T, b: T) -> bool { a < b }";
    for client in [
        "struct Key { id: i64 } fn cmp(a: Key, b: Key) -> bool { less(a, b) }",
        "fn cmp(a: f32, b: f32) -> bool { less(a, b) }",
        "fn cmp() -> bool { less(1.0, 2.0) }",
        "fn cmp<T>(a: T, b: T) -> bool { less(a, b) }",
    ] {
        assert_rejected_with(&format!("{less}\n{client}"), "E0318", "Ord");
    }
    let valid = format!("{less}\nfn cmp<T: Ord>(a: T, b: T) -> bool {{ less(a, b) }}\nfn run() -> bool {{ cmp(1i64, 2i64) }}");
    assert!(check_src(&valid).is_empty());
}

#[test]
fn nested_patterns_must_match_constructor_identity_and_payload() {
    for (ty, pattern, error) in [
        ("Option<u32>", "Err(3u32)", "constructor does not belong"),
        ("Option<u32>", "Some(x, 3u32)", "expected 1 pattern field"),
        ("Option<Result<u32,u32>>", "Some(None)", "constructor does not belong"),
        ("Option<u32>", ".Some", "payload shape"),
        ("Option<(bool, bool)>", "Some((true, _, false))", "expected 2 pattern field"),
        ("Option<E>", "Some(.A(x, _))", "expected 1 pattern field"),
        ("Option<E>", "Some(.A { n })", "payload shape"),
        ("Option<E>", "Some(.B { n, n })", "duplicate pattern field"),
    ] {
        let src = format!("enum E {{ A(u32), B {{ n: u32 }} }}\nfn f(o: {ty}) -> bool {{ if let {pattern} = o {{ true }} else {{ false }} }}");
        assert_rejected_with(&src, "E0320", error);
    }
}

#[test]
fn whole_value_bindings_require_one_owner_and_a_match() {
    assert_rejected_with(
        "fn f(o: Option<u32>) { let outer @ Some(x) = o }",
        "E0320", "refutable binding",
    );
    assert_rejected_with(
        "struct Owned { n: u32 }\nfn f(o: Option<Owned>) { if let outer @ Some(x) = o {} }",
        "E0320", "cannot move a non-Copy field",
    );
}

#[test]
fn generic_enum_payloads_are_checked_before_lowering() {
    for (body, code, message) in [
        ("fn f(o: E<u32>) -> bool { if let .A { x: true } = o { true } else { false } }", "E0301", "expected `u32`"),
        ("fn f() -> E<bool> { .C(3u32) }", "E0301", "expected `bool`"),
        ("fn f() -> E<bool> { E.C(false, true) }", "E0309", "variant expects 1"),
        ("fn f(o: E) {}", "E0309", "expects 1 type argument"),
        ("fn f(o: E<bool, u32>) {}", "E0309", "expects 1 type argument"),
    ] {
        assert_rejected_with(&format!("enum E<T> {{ A {{ x: T }}, B, C(T) }}\n{body}"), code, message);
    }
    assert_rejected_with(
        "enum Loop<T> { More(Loop<Option<T>>), Done(T) }",
        "E0408", "infinite size",
    );
}

#[test]
fn generic_layout_follows_arguments_and_detects_growth_through_indirection() {
    let holder = "enum Holder<T> { Value(T) }";
    for declaration in [
        "enum Loop { Next(Holder<Loop>) }",
        "struct Loop { value: Holder<Holder<Loop>> }",
        "struct Wrap<T> { inner: Holder<Option<T>> }\nenum Loop { More { next: Wrap<Loop> } }",
        "enum Loop { Node(Option<Holder<Loop>>) }",
    ] {
        assert_rejected_with(&format!("{holder}\n{declaration}"), "E0408", "infinite size");
    }
    for source in [
        "enum Rec<T> { Leaf(T), More(Vec<Rec<Option<T>>>) }",
        "struct A<T> { next: Id<B<T>> }\nenum B<U> { Again(Id<A<Option<U>>>) }",
        "enum Pair<A, B> { Next(Id<Pair<B, Option<A>>>) }",
        "struct Wrap<T> { inner: Vec<T> }\nenum Rec<T> { Node(Wrap<Rec<Option<T>>>) }",
    ] {
        assert_rejected_with(source, "E0408", "unbounded generic specialization");
    }
}

#[test]
fn generic_layout_accepts_finite_wrappers_and_stable_recursive_specializations() {
    for source in [
        "enum Holder<T> { Value(T) }\nstruct Pair { x: Holder<Holder<u32>> }",
        "enum Rec<T> { Leaf(T), More(Option<Id<Rec<T>>>) }",
        "enum Rec<T> { Leaf(T), Children(Vec<Rec<T>>) }",
        "enum Flip<A, B> { Next(Id<Flip<B, A>>) }",
        "enum Reset<A, B> { Next(Id<Reset<u32, Option<A>>>) }",
        "enum Phantom<T> { Empty }\nstruct Loop { zero: Phantom<Loop> }",
        "struct Wrap<T> { next: Id<T> }\nenum Loop { More(Wrap<Loop>) }",
    ] {
        let errors = check_src(source);
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
}

#[test]
fn rejects_indexing_non_copy_vec_with_e0401_without_mir_leak() {
    let field_ok_src = r#"
struct Node {
    val: i32,
    label: String,
    children: Vec<Node>,
}

fn first_val(node: Node) -> i32 {
    node.children[0usize].val
}

fn tree_depth(node: Node) -> usize {
    let mut best = 0usize
    for i in 0usize..node.children.len() {
        let d = tree_depth(node.children[i])
        if d > best { best = d }
    }
    best.wrapping_add(1usize)
}
"#;
    assert!(
        check_src(field_ok_src).is_empty(),
        "expected field read and read-borrow call on Vec<Node>[i] to pass: {:?}",
        check_src(field_ok_src)
    );

    let index_src = r#"
struct Node {
    label: String,
    children: Vec<Node>,
}

fn move_child(node: Node) -> usize {
    let n = node.children[0usize]
    n.children.len()
}
"#;
    let index_errors = check_src(index_src);
    assert!(
        index_errors
            .iter()
            .any(|(c, m)| *c == Some("E0401") && m.contains("non-Copy")),
        "expected E0401 for `let n = Vec<Node>[0]`, got {index_errors:?}"
    );
    assert!(
        index_errors.iter().all(|(c, m)| {
            *c != Some("E_TYPE_MISMATCH") && !m.contains("Columns(") && !m.contains("ElemTypeId")
        }),
        "internal MIR type leaked into front-end diagnostics: {index_errors:?}"
    );

    let get_src = r#"
struct Node {
    label: String,
    children: Vec<Node>,
}

fn first_child(node: Node) -> Option<Node> {
    node.children.get(0usize)
}
"#;
    assert_rejected_with(get_src, "E0301", "Option<Node>");

    let get_view_ok = r#"
struct Node {
    label: String,
    children: Vec<Node>,
}

fn first_child(node: Node) -> Option<view Node> from node {
    node.children.get(0usize)
}
"#;
    let view_ok_errors = check_src(get_view_ok);
    assert!(
        view_ok_errors.is_empty(),
        "non-Copy Vec.get returning Option<view Node> must succeed: {view_ok_errors:?}"
    );

    let copy_ok = r#"
fn sum_vec(xs: Vec<i32>) -> i32 {
    let mut acc = 0
    for i in 0usize..xs.len() {
        acc = acc.wrapping_add(xs[i])
    }
    acc
}
"#;
    let ok_errors = check_src(copy_ok);
    assert!(ok_errors.is_empty(), "Copy Vec<i32>[i] must stay valid: {ok_errors:?}");
}
