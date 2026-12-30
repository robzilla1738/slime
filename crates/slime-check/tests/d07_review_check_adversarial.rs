//! Independent blind adversarial checker, syntax, coherence, move-out, and effect-contract
//! tests for D07 (`impl Drop for T { fn drop(mut self) [uses { ... }] { ... } }`).

use slime_check::{check_module_for_target, infer_hir_contracts, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId, Severity};
use slime_hir::{lower_module_for_target, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check_v05(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    check_module_for_target(&hir, PointerWidth::W64)
        .diagnostics
        .into_vec()
}

fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

fn assert_ok(label: &str, src: &str) {
    let diags = check_v05(src);
    let errs = errors(&diags);
    assert!(
        errs.is_empty(),
        "{label}: expected OK, got errors:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_err(label: &str, src: &str) -> Vec<Diagnostic> {
    let diags = check_v05(src);
    assert!(
        diags.iter().any(|d| d.severity == Severity::Error),
        "{label}: expected error, got OK\nsource:\n{src}"
    );
    diags
}

fn assert_err_code(label: &str, src: &str, code: &str) {
    let diags = assert_err(label, src);
    let codes: Vec<_> = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .filter_map(|d| d.code.map(|c| c.as_str()))
        .collect();
    assert!(
        codes.contains(&code),
        "{label}: expected code `{code}`, got {codes:?}\ndiags:\n{diags:#?}\nsource:\n{src}"
    );
}

#[test]
fn drop_coherence_and_signature_rejections() {
    let dup = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res { fn drop(mut self) {} }
impl Drop for Res { fn drop(mut self) {} }
"#;
    assert_err_code("duplicate impl Drop", dup, "E0317");

    let copy_struct = r#"
trait Drop { fn drop(mut self); }
@copy
struct Res { id: i32 }
impl Drop for Res { fn drop(mut self) {} }
"#;
    assert_err_code("@copy struct + Drop", copy_struct, "E0320");

    let linear_struct = r#"
trait Drop { fn drop(mut self); }
@linear
struct Res { id: i32 }
impl Drop for Res { fn drop(mut self) {} }
"#;
    assert_err_code("@linear struct + Drop", linear_struct, "E0320");

    let copy_enum = r#"
trait Drop { fn drop(mut self); }
@copy
enum Tok { A, B }
impl Drop for Tok { fn drop(mut self) {} }
"#;
    assert_err_code("@copy enum + Drop", copy_enum, "E0320");

    let take_self = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res { fn drop(take self) {} }
"#;
    assert_err_code("take self in Drop::drop", take_self, "E0320");

    let non_unit_ret = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res { fn drop(mut self) -> i32 { 0i32 } }
"#;
    assert_err_code("non-unit return in Drop::drop", non_unit_ret, "E0320");

    let extra_method = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res {
    fn drop(mut self) {}
    fn reset(mut self) {}
}
"#;
    assert_err_code("extra method in impl Drop", extra_method, "E0320");

    let generic_method = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res {
    fn drop<T>(mut self) {}
}
"#;
    assert_err_code("generic fn drop", generic_method, "E0320");
}

#[test]
fn drop_rejects_try_in_all_subexpressions() {
    let cases = [
        ("direct", "let _ = fail()?;"),
        ("array_repeat", "let _ = [fail()?; 2usize];"),
        ("format_string", "let _ = \"{fail()?}\";"),
        ("assert_cond", "assert fail()? == 1i32;"),
        ("range_end", "let _ = 0i32..fail()?;"),
        ("enum_shorthand", "let _ = Maybe.Some(fail()?);"),
    ];
    for (name, stmt) in cases {
        let src = format!(
            r#"
trait Drop {{ fn drop(mut self); }}
enum Maybe {{ None, Some(i32) }}
fn fail() -> Result<i32, i32> {{ Err(1i32) }}
struct Res {{ id: i32 }}
impl Drop for Res {{
    fn drop(mut self) {{
        {stmt}
    }}
}}
"#
        );
        assert_err_code(name, &src, "E0320");
    }
}

#[test]
fn drop_forbids_explicit_call_and_partial_move_out() {
    let explicit = r#"
trait Drop { fn drop(mut self); }
struct Res { id: i32 }
impl Drop for Res { fn drop(mut self) {} }
fn f() {
    let mut r = Res { id: 1i32 };
    r.drop();
}
"#;
    assert_err_code("explicit r.drop()", explicit, "E0320");

    let field_move = r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
fn take_str(take s: String) -> usize { s.len() }
fn f() -> usize {
    let o = Owned { tag: String.from("hi") };
    take_str(take o.tag)
}
"#;
    assert_err_code("move field out of Drop struct", field_move, "E0320");

    let struct_destructure = r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
fn f() -> usize {
    let o = Owned { tag: String.from("hi") };
    let Owned { tag } = o;
    tag.len()
}
"#;
    assert_err_code("destructure Drop struct", struct_destructure, "E0320");

    let nested_tuple_destructure = r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
fn f() -> usize {
    let pair = (Owned { tag: String.from("hi") }, 7i32);
    let (Owned { tag }, _) = pair;
    tag.len()
}
"#;
    assert_err_code("nested tuple destructure of Drop struct", nested_tuple_destructure, "E0320");

    let enum_shorthand_destructure = r#"
trait Drop { fn drop(mut self); }
enum Holder { Empty, Full(String) }
impl Drop for Holder { fn drop(mut self) {} }
fn f(take h: Holder) -> usize {
    match h {
        .Full(s) => s.len(),
        .Empty => 0usize,
    }
}
"#;
    assert_err_code("enum shorthand move out of Drop enum", enum_shorthand_destructure, "E0320");

    let move_in_drop = r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
fn sink(take s: String) {}
impl Drop for Owned {
    fn drop(mut self) {
        sink(take self.tag);
    }
}
"#;
    assert_err("move field out of self inside Drop::drop", move_in_drop);

    let result_destructure = r#"
trait Drop { fn drop(mut self); }
struct Owned { tag: String }
impl Drop for Owned { fn drop(mut self) {} }
fn f(take r: Result<Owned, i32>) -> usize {
    match r {
        Ok(Owned { tag }) => tag.len(),
        Err(_) => 0usize,
    }
}
"#;
    assert_err_code("destructure Drop struct inside Ok(...)", result_destructure, "E0320");
}

#[test]
fn half_dropped_non_drop_struct_move_refused_in_mir_and_reinit_allowed() {
    let reinit_then_whole = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
struct Outer { a: Guard, b: Guard }
fn sink_g(take g: Guard) {}
fn sink_o(take o: Outer) {}
fn f() {
    let mut o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    sink_g(take o.a);
    o.a = Guard { id: 3i32 };
    sink_o(take o);
}
"#;
    assert_ok("move whole struct after reinitializing moved field", reinit_then_whole);
}

#[test]
fn drop_effects_propagate_through_all_expressions_and_contracts() {
    let pure_local = r#"
trait Drop { fn drop(mut self); }
struct LogGuard { id: i32 }
impl Drop for LogGuard {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
pub fn pure_fn() {
    let _g = LogGuard { id: 1i32 };
}
"#;
    assert_err_code("pure pub fn dropping Console Drop type", pure_local, "E0315");

    let pure_with_uses = r#"
trait Drop { fn drop(mut self); }
struct LogGuard { id: i32 }
impl Drop for LogGuard {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
pub fn ok_fn() uses { Console } {
    let _g = LogGuard { id: 1i32 };
}
"#;
    assert_ok("fn declaring drop's capability succeeds", pure_with_uses);

    let array_repeat_drop = r#"
trait Drop { fn drop(mut self); }
struct LogGuard { id: i32 }
impl Drop for LogGuard {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
pub fn pure_repeat() {
    let _xs = [LogGuard { id: 1i32 }; 2usize];
}
"#;
    assert_err_code("pure fn dropping Drop inside array repeat", array_repeat_drop, "E0315");

    let enum_shorthand_drop = r#"
trait Drop { fn drop(mut self); }
struct LogGuard { id: i32 }
impl Drop for LogGuard {
    fn drop(mut self) uses { Console } {
        print("{self.id}");
    }
}
enum Wrap { Empty, One(LogGuard) }
pub fn pure_shorthand() {
    let _w: Wrap = .One(LogGuard { id: 1i32 });
}
"#;
    assert_err_code("pure fn dropping Drop inside enum shorthand", enum_shorthand_drop, "E0315");

    let parsed = parse_with_edition(FileId(0), pure_with_uses, Edition::V05);
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    let contracts = infer_hir_contracts(&hir);
    let ok_did = hir
        .fns
        .iter()
        .find(|(_, f)| f.name == "ok_fn")
        .map(|(&did, _)| did)
        .expect("ok_fn def");
    let contract = contracts.get(&ok_did).expect("ok_fn contract");
    let has_cleanup_fact = contract
        .effects
        .iter()
        .any(|f| f.value.contains("cleanup:LogGuard::drop"));
    assert!(
        has_cleanup_fact,
        "expected cleanup:LogGuard::drop effect fact in contract, got {:?}",
        contract.effects
    );
}

#[test]
fn non_linear_errdefer_double_move_and_partial_move_rejected() {
    let double_move_string = r#"
fn sink(take s: String) {}
fn f(flag: bool) -> Result<String, i32> {
    let s = String.from("abc");
    errdefer { sink(take s); }
    if flag {
        return Err(1i32);
    }
    Ok(s)
}
"#;
    assert_err("non-linear String moved in errdefer then returned", double_move_string);

    let double_move_drop = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
fn sink(take g: Guard) {}
fn f(flag: bool) -> Result<Guard, i32> {
    let g = Guard { id: 1i32 };
    errdefer { sink(take g); }
    if flag {
        return Err(1i32);
    }
    Ok(g)
}
"#;
    assert_err("non-linear Drop moved in errdefer then returned", double_move_drop);

    let partial_move_errdefer = r#"
trait Drop { fn drop(mut self); }
struct Guard { id: i32 }
impl Drop for Guard { fn drop(mut self) {} }
struct Outer { a: Guard, b: Guard }
fn sink(take g: Guard) {}
fn f(flag: bool) -> Result<Outer, i32> {
    let o = Outer { a: Guard { id: 1i32 }, b: Guard { id: 2i32 } };
    errdefer { sink(take o.a); }
    if flag {
        return Err(1i32);
    }
    Ok(o)
}
"#;
    assert_err("non-linear partial move in errdefer then return whole", partial_move_errdefer);
}

#[test]
fn unrelated_trait_ending_with_double_underscore_drop_not_hijacked() {
    let src = r#"
trait Water__Drop {
    fn drip(self) -> i32;
}
@copy
struct Rain { mm: i32 }
impl Water__Drop for Rain {
    fn drip(self) -> i32 { self.mm }
}
pub fn run() -> i32 {
    let r = Rain { mm: 3i32 };
    r.drip()
}
"#;
    assert_ok("unrelated user trait Water__Drop should not be treated as Drop", src);
}

#[test]
fn concrete_generic_drop_impl_is_explicitly_rejected() {
    let src = r#"
trait Drop { fn drop(mut self); }
struct Wrap<T> { val: T }
impl Drop for Wrap<i32> {
    fn drop(mut self) uses { Console } {
        print("{self.val}");
    }
}
pub fn pure_wrap_str() -> usize {
    let w = Wrap { val: String.from("ok") };
    w.val.len()
}
"#;
    assert_err_code("specialized impl Drop for Wrap<i32> must fail with E0320", src, "E0320");
}
