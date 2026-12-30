//! Unit tests for `slime-migrate` covering comments, names, lifetimes->`from`,
//! macros->derives/plain code, `unsafe`->`trusted` obligations, and failing controls.

use slime_migrate::{translate_source, MigrateOptions};

fn opts() -> MigrateOptions {
    MigrateOptions::default()
}

#[test]
fn preserves_inner_outer_line_and_block_comments_and_names() {
    let rust = r#"//! Module docs stay intact.

/// Adds two signed integers and preserves this doc comment.
pub fn add_numbers(left_val: i32, right_val: i32) -> i32 {
    // Keep inline explanation before return.
    let total = left_val + right_val; /* block note */
    total // trailing note
}
"#;
    let m = translate_source(rust, "src/lib.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("//! Module docs stay intact."), "missing inner doc:\n{}", m.slime_source);
    assert!(m.slime_source.contains("/// Adds two signed integers"), "missing outer doc:\n{}", m.slime_source);
    assert!(m.slime_source.contains("// Keep inline explanation"), "missing line comment:\n{}", m.slime_source);
    assert!(m.slime_source.contains("/* block note */") || m.slime_source.contains("// trailing note"), "missing inline/trailing comment:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub fn add_numbers(left_val: i32, right_val: i32) -> i32"));
    assert_eq!(m.clean_prod_fn_count(), 1);
    assert_eq!(m.prod_fn_count(), 1);
    assert!(!m.uses_trusted);
    assert!(m.diagnostics.is_empty(), "unexpected diagnostics: {:?}", m.diagnostics);
}

#[test]
fn lifetimes_become_from_clauses_and_view_structs() {
    let rust = r#"
pub struct Token<'a> {
    pub text: &'a str,
    pub pos: usize,
}

pub fn pick_first<'a, 'b>(first: &'a str, _second: &'b str) -> &'a str {
    first
}

impl<'a> Token<'a> {
    pub fn slice(&self) -> &str {
        self.text
    }
}
"#;
    let m = translate_source(rust, "src/tok.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("pub view struct Token {"), "expected view struct:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub fn pick_first(first: str, _second: str) -> str from first"), "expected `from first`:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub fn slice(self) -> str from self"), "expected `from self`:\n{}", m.slime_source);
    assert_eq!(m.clean_prod_fn_count(), 2);
}

#[test]
fn expands_declarative_macro_rules_into_plain_code() {
    let rust = r#"
pub trait Shiftable {
    fn shift(&mut self, delta: i32);
}

macro_rules! impl_shift {
    ($($ty:ident { $($field:ident),* }),* $(,)?) => {
        $(
            impl Shiftable for $ty {
                fn shift(&mut self, delta: i32) {
                    $(self.$field += delta;)*
                }
            }
        )*
    };
}

pub struct Span { pub start: i32, pub end: i32 }
pub struct RangePair { pub lo: i32, pub hi: i32 }

impl_shift!(Span { start, end }, RangePair { lo, hi });
"#;
    let m = translate_source(rust, "src/relocate.rs", &opts()).expect("translate");
    assert!(m.macros_expanded >= 1, "expected macro expansion count >= 1");
    assert!(m.slime_source.contains("impl Shiftable for Span"), "missing Span impl:\n{}", m.slime_source);
    assert!(m.slime_source.contains("impl Shiftable for RangePair"), "missing RangePair impl:\n{}", m.slime_source);
    assert!(m.slime_source.contains("self.start += delta"), "missing self.start += delta:\n{}", m.slime_source);
    assert!(m.slime_source.contains("self.hi += delta"), "missing self.hi += delta:\n{}", m.slime_source);
    assert_eq!(m.clean_prod_fn_count(), 2);
}

#[test]
fn derives_map_safely_and_defer_recursive_box_fields() {
    let rust = r#"
#[derive(Copy, Clone, PartialEq, Debug, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, PartialEq)]
pub enum Expr {
    Num(i32),
    Neg(Box<Expr>),
}
"#;
    let m = translate_source(rust, "src/ast.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("@copy\n@derive(Clone, PartialEq)\npub struct Point"), "Point attrs:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub fn default() -> Point"), "missing Default impl:\n{}", m.slime_source);
    assert!(m.slime_source.contains("deferred derive(Clone)"), "recursive Box derive should be deferred honestly:\n{}", m.slime_source);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_DERIVE_UNSUPPORTED"));
}

#[test]
fn unsafe_and_extern_become_trusted_obligations() {
    let rust = r#"
extern "C" {
    fn ext_read(ptr: *const u8, len: usize) -> i32;
}

pub unsafe fn peek_byte(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}

pub struct Handle(usize);
unsafe impl Send for Handle {}
"#;
    let m = translate_source(rust, "src/ffi.rs", &opts()).expect("translate");
    assert!(m.uses_trusted);
    assert!(m.slime_source.contains("@slime-obligation("), "missing obligation comment:\n{}", m.slime_source);
    assert!(m.obligations.iter().any(|o| o.kind == "ffi_call"));
    assert!(m.obligations.iter().any(|o| o.kind == "pointer_deref"));
    assert!(m.obligations.iter().any(|o| o.kind == "unsafe_fn"));
    assert!(m.obligations.iter().any(|o| o.kind == "thread_safety"));
    assert_eq!(m.clean_prod_fn_count(), 0, "unsafe fn must be flagged for review, never silently clean");
}

#[test]
fn std_macros_casts_keywords_and_option_result_normalize() {
    let rust = r#"
pub fn describe(assert: i32, take: u8) -> String {
    let mut xs = vec![1, 2, 3];
    let _empty: Vec<i32> = vec![];
    let ok = matches!(Some(assert), Option::Some(x) if x > 0);
    let mask = !0u32;
    let widened = take as u32 + mask;
    let s = format!("v={assert} ok={ok} w={widened} {{lit}}");
    assert_eq!(xs.len(), 3usize);
    let _ = Result::<i32, i32>::Ok(1);
    s
}
"#;
    let m = translate_source(rust, "src/std_forms.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("assert_: i32, take_: u8"), "Slime keywords escaped:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Vec.new()"), "vec![] -> Vec.new():\n{}", m.slime_source);
    assert!(m.slime_source.contains("~0u32"), "bitwise int ! -> ~:\n{}", m.slime_source);
    assert!(m.slime_source.contains("take_.to_u32()"), "as cast -> .to_u32():\n{}", m.slime_source);
    assert!(m.slime_source.contains("{{lit}}"), "escaped literal braces:\n{}", m.slime_source);
    assert!(m.slime_source.contains("assert (xs.len()) == (3usize)"), "assert_eq! lowered:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Some(") && !m.slime_source.contains("Option.Some"), "bare Some:\n{}", m.slime_source);
    assert_eq!(m.clean_prod_fn_count(), 1, "diagnostics: {:?}", m.diagnostics);
}

#[test]
fn failing_control_rejects_broken_rust_syntax() {
    let bad = "pub fn broken( { let = ; }";
    let err = translate_source(bad, "src/bad.rs", &opts()).expect_err("must reject invalid Rust");
    assert!(err.to_string().contains("failed to parse src/bad.rs"));
}

#[test]
fn failing_control_flags_inline_asm_and_unexpanded_macros() {
    let rust = r#"
pub fn weird() {
    custom_unknown_macro!(1, 2, 3);
    unsafe { core::arch::asm!("nop"); }
}
"#;
    let m = translate_source(rust, "src/weird.rs", &opts()).expect("parseable Rust");
    assert!(m.uses_trusted);
    assert_eq!(m.clean_prod_fn_count(), 0);
    assert!(m.diagnostics.iter().any(|d| d.code == "M_MACRO_UNEXPANDED"));
    assert!(m.diagnostics.iter().any(|d| d.code == "M_INLINE_ASM"));
}

#[test]
fn regressions_generic_self_qself_closure_assign_and_item_macro() {
    let rust = r#"
use core::fmt::Write as _;

some_item_macro!(foo, bar);

pub struct Boxed<T> {
    pub val: T,
}

impl<T> From<T> for Boxed<T> {
    fn from(val: T) -> Self {
        let _ = <Boxed<T>>::make(val);
        Self { val }
    }
}

pub fn closure_mut(mut total: i64) -> i64 {
    let mut add = |v: i64| total = total + v;
    add(5);
    total
}
"#;
    let m = translate_source(rust, "src/reg.rs", &opts()).expect("translate");
    assert!(!m.slime_source.contains("use core.fmt.Write"), "as _ import must be omitted:\n{}", m.slime_source);
    assert!(!m.slime_source.contains("*/ ()\n"), "item-position macro must not emit trailing ():\n{}", m.slime_source);
    assert!(m.slime_source.contains("Boxed.make(val)"), "QSelf generic args stripped in expr pos:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Boxed { val }"), "Self struct lit strips generic args:\n{}", m.slime_source);
    assert!(m.slime_source.contains("|v: i64| { total = total + v }"), "closure assign wrapped in block:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub fn closure_mut(total: i64) -> i64 {\n    let mut total = total\n"), "by-value mut param must shadow locally, not mutate caller:\n{}", m.slime_source);
}

#[test]
fn regressions_trailing_float_chained_tuple_rest_pat_and_anon_const() {
    let rust = r#"
const _: () = assert!(1 + 1 == 2);

pub fn nums(pair: ((i32, i32), i32), opt: Option<i32>) -> f64 {
    let _x = (pair.0).0;
    let _y = pair.0.0;
    let _m = matches!(opt, Some(..));
    0. + 1.
}
"#;
    let m = translate_source(rust, "src/reg2.rs", &opts()).expect("translate");
    assert!(m.slime_source.contains("const _const_assert_"), "anonymous const must get valid ident:\n{}", m.slime_source);
    assert!(m.slime_source.contains("(pair.0).0"), "chained tuple index parenthesized:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Some(_)"), "tuple struct .. becomes _:\n{}", m.slime_source);
    assert!(m.slime_source.contains("0.0 + 1.0"), "trailing-dot float gets .0:\n{}", m.slime_source);
}
