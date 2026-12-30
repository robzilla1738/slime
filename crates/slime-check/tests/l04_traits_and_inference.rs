//! L04 baseline & regression tests: canonical trait identity, coherence/overlap,
//! supertraits, completeness, default methods, associated items & GATs, conditional
//! and blanket impls, object eligibility, nontransferable captured resources,
//! `impl Trait`, const-generic arithmetic/normalization/defaults, and
//! inference-ID-free nested pattern printing.

use slime_check::{check_module, ConstLen, InferKind, Ty, TypeCtx};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_all(src: &str) -> Vec<Diagnostic> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.into_vec();
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    if hir.diagnostics.has_errors() {
        return hir.diagnostics.into_vec();
    }
    check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn codes(diags: &[Diagnostic]) -> Vec<&str> {
    diags.iter().filter_map(|d| d.code.as_ref().map(|c| c.as_str())).collect()
}

fn has_infer_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'_' {
            let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_ok {
                continue;
            }
            let mut j = i + 1;
            if bytes.get(j) == Some(&b'c') {
                j += 1;
            }
            let digits_start = j;
            while bytes.get(j).is_some_and(|b| b.is_ascii_digit()) {
                j += 1;
            }
            if j > digits_start {
                let next_ok = j == bytes.len()
                    || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
                if next_ok {
                    return true;
                }
            }
        }
    }
    false
}

#[test]
fn passing_control_basic_trait_and_distinct_generic_impls() {
    let src = r#"
trait Tag { fn tag(self) -> i32 }
trait Convert<T> { fn conv(self, x: T) -> i32 }
@copy
struct A { v: i32 }
impl Tag for A { fn tag(self) -> i32 { self.v } }
impl Convert<i32> for A { fn conv(self, x: i32) -> i32 { self.v + x } }
impl Convert<bool> for A { fn conv(self, x: bool) -> i32 { if x { self.v } else { 0 } } }
fn use_tag<T: Tag>(x: T) -> i32 { x.tag() }
pub fn main() -> i32 { use_tag(A { v: 7 }) }
"#;
    let diags = check_all(src);
    assert!(diags.is_empty(), "expected clean control, got {diags:?}");
}

#[test]
fn duplicate_trait_impl_is_rejected_at_both_impl_spans() {
    let src = r#"
trait Score { fn score(self) -> i32 }
struct Player { v: i32 }
impl Score for Player { fn score(self) -> i32 { self.v } }
impl Score for Player { fn score(self) -> i32 { self.v + 1 } }
"#;
    let diags = check_all(src);
    let ambig = diags
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0316"))
        .unwrap_or_else(|| panic!("expected E0316 for duplicate impl, got {diags:?}"));
    let first_impl = src.find("impl Score for Player").expect("first impl span") as u32;
    let second_impl = src.rfind("impl Score for Player").expect("second impl span") as u32;
    assert!(ambig.labels.len() >= 2, "expected both impl spans in labels: {ambig:?}");
    let starts: Vec<u32> = ambig.labels.iter().map(|l| l.span.start).collect();
    assert!(
        starts.contains(&first_impl) && starts.contains(&second_impl),
        "expected spans covering first ({first_impl}) and second ({second_impl}) impl, got {ambig:?}"
    );
}

#[test]
fn overlapping_blanket_and_concrete_impl_rejected_at_both_spans() {
    let src = r#"
trait Base { fn base(self) -> i32 }
trait Ext { fn ext(self) -> i32 }
struct Item { v: i32 }
impl Base for Item { fn base(self) -> i32 { self.v } }
impl<T: Base> Ext for T { fn ext(self) -> i32 { self.base() + 1 } }
impl Ext for Item { fn ext(self) -> i32 { self.v + 2 } }
"#;
    let diags = check_all(src);
    let ambig = diags
        .iter()
        .find(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0316"))
        .unwrap_or_else(|| panic!("expected E0316 for overlapping blanket impl, got {diags:?}"));
    let first = src.find("impl<T: Base> Ext for T").expect("blanket impl span") as u32;
    let second = src.find("impl Ext for Item").expect("concrete impl span") as u32;
    let starts: Vec<u32> = ambig.labels.iter().map(|l| l.span.start).collect();
    assert!(
        starts.contains(&first) && starts.contains(&second),
        "expected both impl spans ({first}, {second}), got {ambig:?}"
    );
}

#[test]
fn missing_supertrait_and_missing_required_method_rejected() {
    let missing_super = r#"
trait Base { fn base(self) -> i32 }
trait Sub: Base { fn sub(self) -> i32 }
struct S { v: i32 }
impl Sub for S { fn sub(self) -> i32 { self.v } }
"#;
    let d1 = check_all(missing_super);
    assert!(
        codes(&d1).contains(&"E0318"),
        "expected E0318 for missing supertrait impl, got {d1:?}"
    );

    let missing_method = r#"
trait Need { fn a(self) -> i32 fn b(self) -> i32 }
struct S { v: i32 }
impl Need for S { fn a(self) -> i32 { self.v } }
"#;
    let d2 = check_all(missing_method);
    assert!(
        codes(&d2).contains(&"E0318"),
        "expected E0318 for missing required method, got {d2:?}"
    );
}

#[test]
fn default_method_and_blanket_and_conditional_impls_check() {
    let src = r#"
trait Core {
    fn raw(self) -> i32
    fn doubled(self) -> i32 { self.raw() * 2 }
}
trait Extra {
    fn triple(self) -> i32
}
impl<T: Core> Extra for T {
    fn triple(self) -> i32 { self.raw() * 3 }
}
struct Wrap<T> { inner: T }
impl<T: Core> Core for Wrap<T> {
    fn raw(self) -> i32 { self.inner.raw() + 10 }
}
struct Good { x: i32 }
struct Bad { x: i32 }
impl Core for Good {
    fn raw(self) -> i32 { self.x }
}
fn use_core<T: Core>(x: T) -> i32 { x.doubled() }
fn use_extra<T: Extra>(x: T) -> i32 { x.triple() }
pub fn ok() -> i32 {
    let w = Wrap { inner: Good { x: 5 } }
    use_core(w) + use_extra(Good { x: 2 })
}
"#;
    let diags = check_all(src);
    assert!(diags.is_empty(), "expected default/blanket/conditional impls clean, got {diags:?}");

    let bad = format!(
        "{src}\npub fn fail() -> i32 {{ use_core(Wrap {{ inner: Bad {{ x: 1 }} }}) }}"
    );
    let bdiags = check_all(&bad);
    assert!(
        codes(&bdiags).contains(&"E0318"),
        "expected E0318 for Wrap<Bad> failing conditional bound, got {bdiags:?}"
    );
}

#[test]
fn associated_types_gats_consts_and_defaults_check() {
    let src = r#"
trait Container {
    type Item = i32
    type Slot<T> = Option<T>
    const CAP: i32 = 16
    fn head(self) -> Self.Item
}
struct Bag { v: i32 }
impl Container for Bag {
    fn head(self) -> i32 { self.v }
}
trait Custom {
    type Out
    const FACTOR: i32
    fn get(self) -> Self.Out
}
struct BoxNum { n: i32 }
impl Custom for BoxNum {
    type Out = i32
    const FACTOR: i32 = 3
    fn get(self) -> i32 { self.n }
}
fn run<T: Custom>(x: T) -> T.Out { x.get() }
pub fn main() -> i32 {
    let b = Bag { v: 1 }
    let c = BoxNum { n: 2 }
    b.head() + Bag.CAP + run(c) + BoxNum.FACTOR
}
"#;
    let diags = check_all(src);
    assert!(diags.is_empty(), "expected assoc items/GATs/defaults clean, got {diags:?}");

    let missing_assoc = r#"
trait Custom {
    type Out
    const FACTOR: i32
    fn get(self) -> Self.Out
}
struct S { n: i32 }
impl Custom for S {
    fn get(self) -> i32 { self.n }
}
"#;
    let mdiag = check_all(missing_assoc);
    assert!(
        codes(&mdiag).contains(&"E0318"),
        "expected E0318 for missing assoc type/const, got {mdiag:?}"
    );
}

#[test]
fn object_eligibility_rejects_non_object_safe_traits() {
    let static_fn = r#"
trait Maker { fn make() -> i32 }
struct M {}
impl Maker for M { fn make() -> i32 { 1 } }
fn f(x: dyn Maker) -> i32 { 0 }
"#;
    assert!(
        !check_all(static_fn).is_empty(),
        "static trait method must be rejected for dyn trait object"
    );

    let generic_method = r#"
trait MapAny { fn id<U>(self, x: U) -> U }
struct M {}
impl MapAny for M { fn id<U>(self, x: U) -> U { x } }
fn f(x: Box<dyn MapAny>) -> i32 { 0 }
"#;
    assert!(
        !check_all(generic_method).is_empty(),
        "generic trait method must be rejected for Box<dyn ...>"
    );

    let self_ret = r#"
trait Dup { fn dup(self) -> Self }
struct M {}
impl Dup for M { fn dup(self) -> Self { M {} } }
fn f(x: dyn Dup) -> i32 { 0 }
"#;
    assert!(
        !check_all(self_ret).is_empty(),
        "Self in return position must be rejected for dyn trait object"
    );

    let assoc_const = r#"
trait HasConst { const K: i32 = 1 fn get(self) -> i32 }
struct M {}
impl HasConst for M { fn get(self) -> i32 { 1 } }
fn f(x: Box<dyn HasConst>) -> i32 { 0 }
"#;
    assert!(
        !check_all(assoc_const).is_empty(),
        "associated const trait must be rejected for Box<dyn ...>"
    );
}

#[test]
fn nontransferable_captured_resource_behind_generic_trait_object_rejected() {
    let src = r#"
@!trusted
trait Worker: Send {
    fn work(self) -> i32
}
struct Job<T> {
    res: T,
}
impl<T> Worker for Job<T> {
    fn work(self) -> i32 { 1 }
}
pub fn bad(p: MutPtr<i32>) -> i32 {
    let j = Job { res: p }
    let w: Box<dyn Worker> = Box.new(j)
    w.work()
}
"#;
    let diags = check_all(src);
    assert!(
        codes(&diags).contains(&"E0425"),
        "expected E0425 rejecting nontransferable MutPtr inside Box<dyn Worker>, got {diags:?}"
    );
}

#[test]
fn impl_trait_in_argument_and_return_positions() {
    let ok = r#"
trait Val { fn v(self) -> i32 }
@copy
struct N { x: i32 }
impl Val for N { fn v(self) -> i32 { self.x } }
fn make(x: i32) -> impl Val { N { x: x } }
fn read(item: impl Val) -> i32 { item.v() + 1 }
pub fn main() -> i32 { read(make(41)) }
"#;
    let diags = check_all(ok);
    assert!(diags.is_empty(), "expected impl Trait ok, got {diags:?}");

    let bad_branch = r#"
trait Val { fn v(self) -> i32 }
struct A { x: i32 }
struct B { x: i32 }
impl Val for A { fn v(self) -> i32 { self.x } }
impl Val for B { fn v(self) -> i32 { self.x } }
fn make(flag: bool) -> impl Val {
    if flag { A { x: 1 } } else { B { x: 2 } }
}
"#;
    let bdiags = check_all(bad_branch);
    assert!(
        !bdiags.is_empty(),
        "expected error for conflicting concrete types behind impl Trait return"
    );
}

#[test]
fn const_generic_arithmetic_normalization_and_defaults() {
    let ok = r#"
struct Ring<T, const N: usize = 4> { buf: [T; N] }
struct Pair<T, U = i32> { first: T, second: U }
fn same_len<T, const N: usize>(a: [T; N + 1], b: [T; 1 + N]) -> bool { true }
fn double_len<T, const N: usize>(a: [T; N * 2], b: [T; N + N]) -> bool { true }
fn identity_len<T, const N: usize>(a: [T; N + 0], b: [T; N]) -> bool { true }
fn take_ring3(r: Ring<i32, 3>) -> i32 { r.buf[0usize] }
pub fn main() -> i32 {
    let r: Ring<i32, 1 + 2> = Ring { buf: [1, 2, 3] }
    let d: Ring<i32> = Ring { buf: [4, 5, 6, 7] }
    let p: Pair<bool> = Pair { first: true, second: 9 }
    let _ = same_len([1, 2, 3], [4, 5, 6])
    let _ = double_len([1, 2, 3, 4], [5, 6, 7, 8])
    let _ = identity_len([1, 2], [3, 4])
    take_ring3(r) + d.buf[0usize] + p.second
}
"#;
    let diags = check_all(ok);
    assert!(diags.is_empty(), "expected const arithmetic/defaults ok, got {diags:?}");

    let div_zero = "struct Bad<T, const N: usize> { buf: [T; N / 0] }";
    assert!(
        codes(&check_all(div_zero)).contains(&"E0320"),
        "expected E0320 for div by zero in const length"
    );
}

#[test]
fn nested_pattern_printing_never_exposes_inference_ids() {
    let mut tctx = TypeCtx::new();
    let v0 = tctx.fresh(InferKind::General);
    let c1 = tctx.fresh(InferKind::Const);
    let Ty::Infer(cv) = c1 else { unreachable!() };
    let nested = Ty::Tuple(vec![
        Ty::Option(Box::new(v0.clone())),
        Ty::Array(Box::new(v0), Some(ConstLen::Infer(cv))),
    ]);
    let parsed = parse(FileId(0), "struct S { x: i32 }");
    let hir = lower_module(ModuleId(0), &parsed.module);
    let shown = nested.display(&hir);
    assert!(
        !has_infer_id(&shown),
        "Ty::display leaked raw inference ID in `{shown}`"
    );

    let diag_src = r#"
fn inspect(x: Option<(i32, Vec<Option<i32>>)>) -> i32 {
    match x {
        Some((a, _)) => a,
        None => 0,
    }
}
fn bad_pat() -> i32 {
    let v = Vec.new()
    match (Some(v), 1) {
        (None, true) => 0,
        _ => 1,
    }
}
"#;
    for d in check_all(diag_src) {
        assert!(
            !has_infer_id(&d.message),
            "diagnostic message leaked raw inference ID: `{}`",
            d.message
        );
        for lbl in &d.labels {
            assert!(
                !has_infer_id(&lbl.message),
                "diagnostic label leaked raw inference ID: `{}`",
                lbl.message
            );
        }
    }

    let forall_diags = check_all(r#"
test "bad_forall" (forall x: Option<i32>) {
    assert(true)
}
"#);
    assert!(
        forall_diags.iter().any(|d| d.message.contains("Option<i32>"))
            && forall_diags.iter().all(|d| !d.message.contains("Option(Int(")),
        "expected surface type Display in forall diagnostic, got {forall_diags:?}"
    );
}
