//! Blind adversarial reviewer tests for L04 (generic interfaces, coherence,
//! object safety, transferability, opaque returns, const normalization, and diagnostics).

use slime_check::check_module;
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_diags(src: &str) -> Vec<Diagnostic> {
    let parsed = parse(FileId(0), src);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse error for:\n{src}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let mut diags: Vec<Diagnostic> = hir
        .diagnostics
        .as_slice()
        .iter()
        .filter(|d| d.is_error())
        .cloned()
        .collect();
    diags.extend(
        check_module(&hir)
            .diagnostics
            .into_vec()
            .into_iter()
            .filter(|d| d.is_error()),
    );
    diags
}

fn error_codes(src: &str) -> Vec<String> {
    check_diags(src)
        .into_iter()
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect()
}

#[test]
fn generic_impl_must_not_bypass_send_or_sync_supertrait_bound() {
    let src = r#"
@!trusted
trait Worker: Send {
    fn work(self) -> i32
}
@copy
struct RawWrap<T> { ptr: MutPtr<i32> }
impl<T> Worker for RawWrap<T> {
    fn work(self) -> i32 { 1 }
}
"#;
    let codes = error_codes(src);
    assert!(
        codes.iter().any(|c| c == "E0425"),
        "generic impl of `Worker: Send` for `!Send` `RawWrap<T>` must fail with E0425, got {codes:?}"
    );

    let unused_generic = r#"
@!trusted
trait Worker: Send {
    fn work(self) -> i32
}
@copy
struct RawBox { ptr: MutPtr<i32> }
impl<T> Worker for RawBox {
    fn work(self) -> i32 { 1 }
}
"#;
    let unused_codes = error_codes(unused_generic);
    assert!(
        unused_codes.iter().any(|c| c == "E0425"),
        "unused generic param must not bypass `Send` supertrait on `impl<T> Worker for RawBox`, got {unused_codes:?}"
    );
}

#[test]
fn trait_impl_must_reject_mismatched_param_type() {
    let wrong_param = r#"
trait Adder {
    fn add_one(self, x: i32) -> i32
}
@copy
struct S { v: i32 }
impl Adder for S {
    fn add_one(self, x: bool) -> i32 { if x { 1 } else { 0 } }
}
"#;
    assert!(
        !check_diags(wrong_param).is_empty(),
        "impl method with wrong parameter type (`bool` vs `i32`) must be rejected"
    );
}

#[test]
fn trait_impl_must_reject_mismatched_return_type() {
    let wrong_ret = r#"
trait Getter {
    fn value(self) -> i32
}
@copy
struct S { v: i32 }
impl Getter for S {
    fn value(self) -> bool { true }
}
"#;
    assert!(
        !check_diags(wrong_ret).is_empty(),
        "impl method with wrong return type (`bool` vs `i32`) must be rejected"
    );
}

#[test]
fn trait_impl_must_reject_extra_effect() {
    let extra_effect = r#"
trait Pure {
    fn step(self) -> i32
}
@copy
struct S { v: i32 }
impl Pure for S {
    fn step(self) -> i32 uses { Clock } {
        let _ = Clock.delta_secs()
        self.v
    }
}
"#;
    assert!(
        !check_diags(extra_effect).is_empty(),
        "impl method adding undeclared `uses {{ Clock }}` effect must be rejected"
    );
}

#[test]
fn trait_impl_rejects_unknown_assoc_type() {
    let unknown_assoc_type = r#"
trait Empty {
    fn id(self) -> i32
}
@copy
struct S { v: i32 }
impl Empty for S {
    type Surprise = i32
    fn id(self) -> i32 { self.v }
}
"#;
    assert!(
        !check_diags(unknown_assoc_type).is_empty(),
        "impl with undeclared associated type `Surprise` must be rejected"
    );
}

#[test]
fn trait_impl_rejects_unknown_assoc_const() {
    let unknown_assoc_const = r#"
trait Empty {
    fn id(self) -> i32
}
@copy
struct S { v: i32 }
impl Empty for S {
    const EXTRA: i32 = 7
    fn id(self) -> i32 { self.v }
}
"#;
    assert!(
        !check_diags(unknown_assoc_const).is_empty(),
        "impl with undeclared associated const `EXTRA` must be rejected"
    );
}

#[test]
fn trait_impl_rejects_wrong_assoc_const_type() {
    let wrong_const_type = r#"
trait SizedCap {
    const CAP: i32
    fn cap(self) -> i32
}
@copy
struct S { v: i32 }
impl SizedCap for S {
    const CAP: bool = true
    fn cap(self) -> i32 { self.v }
}
"#;
    assert!(
        !check_diags(wrong_const_type).is_empty(),
        "impl associated const with mismatched type (`bool` vs `i32`) must be rejected"
    );
}

#[test]
fn object_safety_cannot_be_bypassed_via_type_alias() {
    let alias_bypass = r#"
trait NonSafe {
    fn clone_me(self) -> Self
}
type Alias = NonSafe
fn take_obj(x: dyn Alias) -> i32 { 0 }
"#;
    let codes = error_codes(alias_bypass);
    assert!(
        codes.iter().any(|c| c == "E0311"),
        "type alias must not bypass object safety for `dyn Alias`, got {codes:?}"
    );
}

#[test]
fn dyn_trait_coercion_rejects_non_send_value() {
    let dyn_non_send_coerce = r#"
@!trusted
trait SendTask: Send {
    fn run(self) -> i32
}
@copy
struct Bad { p: MutPtr<i32> }
impl SendTask for Bad {
    fn run(self) -> i32 { 1 }
}
fn erase_borrow(b: Bad) -> i32 {
    let d: dyn SendTask = b
    d.run()
}
"#;
    let diags = check_diags(dyn_non_send_coerce);
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0425")),
        "coercing `!Send` value into `dyn SendTask` must fail with E0425, got {diags:?}"
    );
}

#[test]
fn box_dyn_rejects_linear_captured_resource() {
    let linear_behind_dyn = r#"
@linear
struct Ticket { id: i32 }
trait Handler {
    fn run(self) -> i32
}
impl Handler for Ticket {
    fn run(self) -> i32 { self.id }
}
fn box_ticket(take t: Ticket) -> Box<dyn Handler> {
    Box.new(t)
}
"#;
    let lin_diags = check_diags(linear_behind_dyn);
    assert!(
        !lin_diags.is_empty(),
        "nontransferable `@linear` resource captured behind `Box<dyn Handler>` must be rejected, got {lin_diags:?}"
    );
}

#[test]
fn box_dyn_send_rejects_generic_erasure_of_non_send_resource() {
    let src = r#"
@!trusted
trait SendWork: Send {
    fn run(self) -> i32
}
@copy
struct RawPtr<T> { ptr: MutPtr<i32> }
impl<T> SendWork for RawPtr<T> {
    fn run(self) -> i32 { 1 }
}
fn box_generic<T: SendWork>(take x: T) -> Box<dyn SendWork> {
    Box.new(x)
}
fn bad(r: RawPtr<i32>) -> Box<dyn SendWork> {
    box_generic(r)
}
"#;
    let diags = check_diags(src);
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0425")),
        "generic erasure of `!Send` value behind `Box<dyn SendWork>` must fail with E0425, got {diags:?}"
    );
}

#[test]
fn box_dyn_send_generic_accepts_valid_send_and_rejects_non_send_dyn_coerce() {
    let valid_src = r#"
trait SendWork: Send {
    fn run(self) -> i32
}
@copy
struct Good { v: i32 }
impl SendWork for Good {
    fn run(self) -> i32 { self.v }
}
fn box_generic<T: SendWork>(take x: T) -> Box<dyn SendWork> {
    Box.new(x)
}
fn ok() -> Box<dyn SendWork> {
    box_generic(Good { v: 1 })
}
"#;
    let valid_diags = check_diags(valid_src);
    assert!(
        valid_diags.is_empty(),
        "valid `T: SendWork` generic boxing must succeed, got {valid_diags:?}"
    );

    let dyn_bypass = r#"
@!trusted
trait SendTask: Send {
    fn run(self) -> i32
}
@copy
struct Bad<T> { p: MutPtr<i32> }
impl<T> SendTask for Bad<T> {
    fn run(self) -> i32 { 1 }
}
fn erase_borrow(b: Bad<i32>) -> i32 {
    let d: dyn SendTask = b
    d.run()
}
"#;
    let bypass_diags = check_diags(dyn_bypass);
    assert!(
        bypass_diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0425")),
        "coercing `!Send` `Bad<i32>` into `dyn SendTask` must fail with E0425, got {bypass_diags:?}"
    );
}

#[test]
fn opaque_impl_trait_hides_concrete_type_identity() {
    let concrete_leak = r#"
trait Show {
    fn val(self) -> i32
}
@copy
struct One { v: i32 }
impl Show for One {
    fn val(self) -> i32 { self.v }
}
fn make(v: i32) -> impl Show {
    One { v: v }
}
fn bad_caller() -> i32 {
    let x: One = make(1)
    x.val()
}
"#;
    assert!(
        !check_diags(concrete_leak).is_empty(),
        "opaque `-> impl Show` must not allow caller to unify return value with concrete `One`"
    );

    let two_types = r#"
trait Show {
    fn val(self) -> i32
}
@copy
struct One { v: i32 }
@copy
struct Two { v: i32 }
impl Show for One { fn val(self) -> i32 { self.v } }
impl Show for Two { fn val(self) -> i32 { self.v } }
fn make(flag: bool) -> impl Show {
    if flag { One { v: 1 } } else { Two { v: 2 } }
}
"#;
    assert!(
        !check_diags(two_types).is_empty(),
        "opaque `-> impl Show` must reject returning two different concrete types"
    );
}

#[test]
fn const_generic_type_arg_arithmetic_must_not_erase_to_error() {
    let mismatched = r#"
struct Ring<T, const N: usize> { buf: [T; N] }
fn bad<const N: usize>(r: Ring<f32, N + 1>) -> Ring<f32, N + 2> {
    r
}
"#;
    assert!(
        !check_diags(mismatched).is_empty(),
        "`Ring<f32, N + 1>` must NOT unify with `Ring<f32, N + 2>` (must not erase to Ty::Error)"
    );

    let equiv_ok = r#"
struct Ring<T, const N: usize> { buf: [T; N] }
fn ok<const N: usize>(r: Ring<f32, N + 1>) -> Ring<f32, 1 + N> {
    r
}
"#;
    let diags = check_diags(equiv_ok);
    assert!(
        diags.is_empty(),
        "`Ring<f32, N + 1>` should normalize equal to `Ring<f32, 1 + N>`, got {diags:?}"
    );
}

#[test]
fn const_generic_overflow_coefficient_rejected_even_on_64_bit() {
    let overflow_coeff = r#"
fn huge<const N: usize>(x: [i32; (100000 * N) * 100000]) -> usize { x.len() }
"#;
    let codes = error_codes(overflow_coeff);
    assert!(
        codes.iter().any(|c| c == "E0320"),
        "symbolic const coeff > u32::MAX must fail with E0320 on 64-bit too, got {codes:?}"
    );
}

#[test]
fn diagnostics_never_expose_raw_inference_ids_or_debug_ty() {
    let nested_pat = r#"
fn mismatch() -> i32 {
    let xs = [(Some(1), Ok(2))]
    let (Some((a, b)), [c, d]) = xs
    a + b + c + d
}
"#;
    for d in check_diags(nested_pat) {
        for text in std::iter::once(d.message.as_str())
            .chain(d.labels.iter().map(|l| l.message.as_str()))
            .chain(d.helps.iter().map(|h| h.as_str()))
        {
            assert!(
                !contains_infer_id(text),
                "leaked inference ID in diagnostic text: {text:?}"
            );
        }
    }

    let forall_bad = r#"
test "bad forall" (forall x: Option<i32>) {
    assert true
}
"#;
    for d in check_diags(forall_bad) {
        let msg = d.message.as_str();
        assert!(
            !msg.contains("Option(") && !msg.contains("InferVar") && !contains_infer_id(msg),
            "forall diagnostic leaked Rust Debug Ty format: {msg:?}"
        );
    }
}

#[test]
fn ambiguity_and_coherence_report_both_impl_spans() {
    let dup = r#"
trait Foo { fn bar(self) -> i32 }
@copy
struct S { v: i32 }
impl Foo for S { fn bar(self) -> i32 { 1 } }
impl Foo for S { fn bar(self) -> i32 { 2 } }
"#;
    let diags = check_diags(dup);
    let e = diags
        .iter()
        .find(|d| d.code.map(|c| c.as_str()) == Some("E0316"))
        .expect("expected E0316 for duplicate impl");
    assert!(
        e.labels.len() >= 2,
        "duplicate impl diagnostic must cite both impl spans, got {e:?}"
    );
    assert_ne!(e.labels[0].span, e.labels[1].span, "both impl spans must be distinct");

    let ambig = r#"
trait Left { fn pick(self) -> i32 }
trait Right { fn pick(self) -> i32 }
@copy
struct S { v: i32 }
impl Left for S { fn pick(self) -> i32 { 10 } }
impl Right for S { fn pick(self) -> i32 { 20 } }
fn run(s: S) -> i32 { s.pick() }
"#;
    let adiags = check_diags(ambig);
    let ae = adiags
        .iter()
        .find(|d| d.code.map(|c| c.as_str()) == Some("E0317"))
        .expect("expected E0317 for ambiguous trait method");
    assert!(
        ae.labels.len() >= 3,
        "ambiguous method diagnostic must cite call site + both impl spans, got {ae:?}"
    );
}

#[test]
fn supertrait_diamond_and_blanket_overlap_behave_consistently() {
    let diamond = r#"
trait Base { fn id(self) -> i32 }
trait Left: Base { fn l(self) -> i32 }
trait Right: Base { fn r(self) -> i32 }
@copy
struct S { v: i32 }
impl Base for S { fn id(self) -> i32 { self.v } }
impl Left for S { fn l(self) -> i32 { 1 } }
impl Right for S { fn r(self) -> i32 { 2 } }
fn read_id<T: Left + Right>(x: T) -> i32 { x.id() }
fn run(s: S) -> i32 { read_id(s) }
"#;
    let ddiags = check_diags(diamond);
    assert!(
        ddiags.is_empty(),
        "diamond supertrait method from common `Base` must not be ambiguous: {ddiags:?}"
    );

    let blanket_overlap = r#"
trait BaseA { fn a(self) -> i32 }
trait BaseB { fn b(self) -> i32 }
trait Derived { fn d(self) -> i32 }
impl<T: BaseA> Derived for T { fn d(self) -> i32 { 1 } }
impl<T: BaseB> Derived for T { fn d(self) -> i32 { 2 } }
"#;
    let bcodes = error_codes(blanket_overlap);
    assert!(
        bcodes.iter().any(|c| c == "E0316"),
        "overlapping blanket impls must be rejected with E0316, got {bcodes:?}"
    );
}

#[test]
fn type_alias_cannot_bypass_coherence_or_duplicate_impl() {
    let src = r#"
trait Mark { fn m(self) -> i32 }
@copy
struct Real { v: i32 }
type Alias = Real
impl Mark for Real { fn m(self) -> i32 { 1 } }
impl Mark for Alias { fn m(self) -> i32 { 2 } }
"#;
    let codes = error_codes(src);
    assert!(
        codes.iter().any(|c| c == "E0316"),
        "duplicate impl via type alias must be rejected with E0316, got {codes:?}"
    );
}

#[test]
fn generic_assoc_const_disambiguates_active_trait_bound() {
    let src = r#"
trait Left { const N: i32 }
trait Right { const N: i32 }
@copy
struct Both { v: i32 }
impl Left for Both { const N: i32 = 11 }
impl Right for Both { const N: i32 = 22 }
fn read_left<T: Left>(x: T) -> i32 { T.N }
fn read_right<T: Right>(x: T) -> i32 { T.N }
fn bad_missing<T: Left>(x: T) -> i32 { T.NOPE }
"#;
    let diags = check_diags(src);
    assert!(
        diags.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0306")),
        "missing associated constant on bounded type param `T.NOPE` must emit E0306, got {diags:?}"
    );
}

fn contains_infer_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let at_word_start = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if at_word_start && bytes[i] == b'_' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'c' {
                j += 1;
            }
            if j < bytes.len() && bytes[j].is_ascii_digit() {
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let at_end = j == bytes.len() || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
                if at_end {
                    return true;
                }
            }
        }
        i += 1;
    }
    text.contains("Infer(") || text.contains("InferVar") || text.contains("TypeParam(")
}
