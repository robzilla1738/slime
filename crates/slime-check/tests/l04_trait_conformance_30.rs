//! L04 raised-bar conformance suite: 30 distinct trait shapes ported from the
//! Slime Rust workspace (`slime-syntax`, `slime-vm`, `slime-store`, `slime-check`,
//! `slime-mir`, and std idioms) plus accept/refuse pairs for every L04 trait rule.

use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_check::check_module;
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

fn assert_accept(name: &str, src: &str) {
    let diags = check_all(src);
    assert!(diags.is_empty(), "shape `{name}` should be accepted, got {diags:?}");
}

fn assert_refuse(name: &str, src: &str, expected_code: Option<&str>) {
    let diags = check_all(src);
    assert!(!diags.is_empty(), "case `{name}` should be refused, but passed cleanly");
    if let Some(code) = expected_code {
        assert!(
            diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some(code)),
            "case `{name}` expected code {code}, got {diags:?}"
        );
    }
}

#[test]
fn thirty_trait_shapes_check_cleanly() {
    let shapes: [(&str, &str); 30] = [
        // 1. Marker trait (Sealed / empty trait shape)
        ("01_marker_trait", r#"
trait Sealed {}
struct Token { id: i32 }
impl Sealed for Token {}
fn check_sealed<T: Sealed>(t: T) -> i32 { 1 }
pub fn main() -> i32 { check_sealed(Token { id: 1 }) }
"#),
        // 2. Single-method reader (WriteTraceHook / Relocate-style query)
        ("02_single_reader", r#"
trait Named { fn kind_id(self) -> i32 }
struct Node { k: i32 }
impl Named for Node { fn kind_id(self) -> i32 { self.k } }
pub fn main() -> i32 { Node { k: 7 }.kind_id() }
"#),
        // 3. Mutating receiver (CapabilityProvider / stateful cursor)
        ("03_mut_receiver", r#"
trait Resettable { fn reset(mut self) -> i32 }
struct Accum { n: i32 }
impl Resettable for Accum { fn reset(mut self) -> i32 { let old = self.n; self.n = 0; old } }
pub fn main() -> i32 { let mut a = Accum { n: 9 }; a.reset() }
"#),
        // 4. Consuming receiver (`take self`, builder finish shape)
        ("04_take_receiver", r#"
trait IntoCode { fn into_code(take self) -> i32 }
struct Builder { code: i32 }
impl IntoCode for Builder { fn into_code(take self) -> i32 { self.code } }
pub fn main() -> i32 { Builder { code: 42 }.into_code() }
"#),
        // 5. Multiple required methods (StoreFs shape)
        ("05_multi_method", r#"
trait StoreFs {
    fn exists(self, id: i32) -> bool
    fn size(self, id: i32) -> i32
    fn write_len(mut self, id: i32, n: i32) -> i32
}
struct MemFs { cap: i32 }
impl StoreFs for MemFs {
    fn exists(self, id: i32) -> bool { id < self.cap }
    fn size(self, id: i32) -> i32 { if id < self.cap { 16 } else { 0 } }
    fn write_len(mut self, id: i32, n: i32) -> i32 { self.cap = self.cap + n; self.cap }
}
pub fn main() -> i32 { let mut f = MemFs { cap: 4 }; if f.exists(1) { f.size(1) + f.write_len(1, 2) } else { 0 } }
"#),
        // 6. Default method calling required method
        ("06_default_method", r#"
trait Metric {
    fn raw(self) -> i32
    fn scaled(self, k: i32) -> i32 { self.raw() * k }
}
struct Sample { v: i32 }
impl Metric for Sample { fn raw(self) -> i32 { self.v } }
fn eval<T: Metric>(m: T) -> i32 { m.scaled(3) }
pub fn main() -> i32 { eval(Sample { v: 4 }) }
"#),
        // 7. Overriding a default method
        ("07_override_default", r#"
trait Scorer {
    fn base(self) -> i32
    fn bonus(self) -> i32 { self.base() + 1 }
}
struct Boss { hp: i32 }
impl Scorer for Boss {
    fn base(self) -> i32 { self.hp }
    fn bonus(self) -> i32 { self.hp * 2 }
}
pub fn main() -> i32 { Boss { hp: 5 }.bonus() }
"#),
        // 8. Chained default methods (c -> b -> a)
        ("08_chained_defaults", r#"
trait Chain {
    fn a(self) -> i32
    fn b(self) -> i32 { self.a() + 10 }
    fn c(self) -> i32 { self.b() * 2 }
}
struct One { v: i32 }
impl Chain for One { fn a(self) -> i32 { self.v } }
fn run<T: Chain>(x: T) -> i32 { x.c() }
pub fn main() -> i32 { run(One { v: 3 }) }
"#),
        // 9. Single supertrait
        ("09_single_supertrait", r#"
trait Base { fn id(self) -> i32 }
trait Derived: Base { fn extra(self) -> i32 }
struct Rec { x: i32 }
impl Base for Rec { fn id(self) -> i32 { self.x } }
impl Derived for Rec { fn extra(self) -> i32 { self.x + 1 } }
fn both<T: Derived>(r: T) -> i32 { r.id() + r.extra() }
pub fn main() -> i32 { both(Rec { x: 5 }) }
"#),
        // 10. Diamond supertrait (`D: B + C`, `B: A`, `C: A`)
        ("10_diamond_supertrait", r#"
trait A { fn a(self) -> i32 }
trait B: A { fn b(self) -> i32 }
trait C: A { fn c(self) -> i32 }
trait D: B + C { fn d(self) -> i32 }
struct Hub { v: i32 }
impl A for Hub { fn a(self) -> i32 { self.v } }
impl B for Hub { fn b(self) -> i32 { self.v + 1 } }
impl C for Hub { fn c(self) -> i32 { self.v + 2 } }
impl D for Hub { fn d(self) -> i32 { self.v + 3 } }
fn total<T: D>(h: T) -> i32 { h.a() + h.b() + h.c() + h.d() }
pub fn main() -> i32 { total(Hub { v: 1 }) }
"#),
        // 11. Builtin supertrait (`Send` / `Sync` like `PgReadWrite`)
        ("11_builtin_supertrait", r#"
trait SendJob: Send { fn run(self) -> i32 }
trait SyncView: Sync { fn peek(self) -> i32 }
@copy struct Job { x: i32 }
impl SendJob for Job { fn run(self) -> i32 { self.x } }
impl SyncView for Job { fn peek(self) -> i32 { self.x } }
fn fire<T: SendJob>(j: T) -> i32 { j.run() }
pub fn main() -> i32 { fire(Job { x: 3 }) }
"#),
        // 12. Associated type (required)
        ("12_assoc_type", r#"
trait Unwrap {
    type Output
    fn unwrap_val(self) -> Self.Output
}
struct WrapInt { v: i32 }
impl Unwrap for WrapInt {
    type Output = i32
    fn unwrap_val(self) -> i32 { self.v }
}
fn pull<T: Unwrap>(x: T) -> T.Output { x.unwrap_val() }
pub fn main() -> i32 { pull(WrapInt { v: 8 }) }
"#),
        // 13. Associated type with default
        ("13_assoc_type_default", r#"
trait Reader {
    type Item = i32
    fn read(self) -> Self.Item
}
struct Fixed { v: i32 }
impl Reader for Fixed { fn read(self) -> i32 { self.v } }
pub fn main() -> i32 { Fixed { v: 11 }.read() }
"#),
        // 14. Associated type with bound
        ("14_assoc_type_bound", r#"
trait Keyed {
    type Key: Ord
    fn key(self) -> Self.Key
}
struct Entry { k: i32 }
impl Keyed for Entry {
    type Key = i32
    fn key(self) -> i32 { self.k }
}
pub fn main() -> i32 { Entry { k: 2 }.key() }
"#),
        // 15. Generic associated type (GAT)
        ("15_gat", r#"
trait Family {
    type Slot<T>
    fn tag(self) -> i32
}
struct OptFam { n: i32 }
impl Family for OptFam {
    type Slot<T> = Option<T>
    fn tag(self) -> i32 { self.n }
}
pub fn main() -> i32 { OptFam { n: 6 }.tag() }
"#),
        // 16. Associated constant (required)
        ("16_assoc_const_required", r#"
trait TagConst {
    const ID: i32
    fn id(self) -> i32
}
struct Alpha {}
impl TagConst for Alpha {
    const ID: i32 = 17
    fn id(self) -> i32 { 17 }
}
pub fn main() -> i32 { Alpha.ID + Alpha {}.id() }
"#),
        // 17. Associated constant with default
        ("17_assoc_const_default", r#"
trait Limits {
    const MAX: i32 = 64
    fn cur(self) -> i32
}
struct Pool { n: i32 }
impl Limits for Pool { fn cur(self) -> i32 { self.n } }
pub fn main() -> i32 { Pool.MAX - Pool { n: 4 }.cur() }
"#),
        // 18. Generic trait with disjoint impls (`Convert<T>`)
        ("18_generic_trait_disjoint", r#"
trait Convert<T> { fn conv(self, x: T) -> i32 }
struct C {}
impl Convert<i32> for C { fn conv(self, x: i32) -> i32 { x + 1 } }
impl Convert<bool> for C { fn conv(self, x: bool) -> i32 { if x { 2 } else { 0 } } }
pub fn main() -> i32 { let c = C {}; c.conv(3) + c.conv(true) }
"#),
        // 19. Generic trait with default type parameter (`Combine<Rhs = Self>`)
        ("19_generic_trait_default_param", r#"
trait Combine<Rhs = i32> { fn combine(self, rhs: Rhs) -> i32 }
struct Acc { v: i32 }
impl Combine for Acc { fn combine(self, rhs: i32) -> i32 { self.v + rhs } }
pub fn main() -> i32 { Acc { v: 10 }.combine(5) }
"#),
        // 20. Generic method on a trait
        ("20_generic_trait_method", r#"
trait Mapper { fn pick<T>(self, a: T, b: i32) -> i32 }
struct Picker {}
impl Mapper for Picker { fn pick<T>(self, a: T, b: i32) -> i32 { b } }
pub fn main() -> i32 { Picker {}.pick(true, 13) }
"#),
        // 21. Static associated constructor (`Default` shape)
        ("21_static_assoc_fn", r#"
trait Zeroed { fn zero() -> i32 }
struct Counter {}
impl Zeroed for Counter { fn zero() -> i32 { 0 } }
pub fn main() -> i32 { Counter.zero() }
"#),
        // 22. Unconditional generic impl (`impl<T> Trait for Wrap<T>`)
        ("22_generic_impl", r#"
trait HasTag { fn tag(self) -> i32 }
struct Boxed<T> { v: T }
impl<T> HasTag for Boxed<T> { fn tag(self) -> i32 { 9 } }
fn read<T: HasTag>(x: T) -> i32 { x.tag() }
pub fn main() -> i32 { read(Boxed { v: true }) }
"#),
        // 23. Conditional impl (`impl<T: Hashable> Hashable for Pair<T>`)
        ("23_conditional_impl", r#"
trait Hashable { fn h(self) -> i32 }
struct Pair<T> { a: T, b: T }
impl<T: Hashable> Hashable for Pair<T> { fn h(self) -> i32 { self.a.h() * 31 + self.b.h() } }
struct Num { v: i32 }
impl Hashable for Num { fn h(self) -> i32 { self.v } }
fn calc<T: Hashable>(x: T) -> i32 { x.h() }
pub fn main() -> i32 { calc(Pair { a: Num { v: 1 }, b: Num { v: 2 } }) }
"#),
        // 24. Blanket impl (`impl<T: Core> Ext for T`)
        ("24_blanket_impl", r#"
trait Core { fn c(self) -> i32 }
trait Ext { fn e(self) -> i32 }
impl<T: Core> Ext for T { fn e(self) -> i32 { self.c() + 100 } }
struct V { x: i32 }
impl Core for V { fn c(self) -> i32 { self.x } }
fn call<T: Ext>(t: T) -> i32 { t.e() }
pub fn main() -> i32 { call(V { x: 7 }) }
"#),
        // 25. Multiple trait bounds (`T: A + B`)
        ("25_multi_bounds", r#"
trait A { fn a(self) -> i32 }
trait B { fn b(self) -> i32 }
struct AB { x: i32 }
impl A for AB { fn a(self) -> i32 { self.x } }
impl B for AB { fn b(self) -> i32 { self.x * 2 } }
fn sum<T: A + B>(v: T) -> i32 { v.a() + v.b() }
pub fn main() -> i32 { sum(AB { x: 4 }) }
"#),
        // 26. `where` clause trait bounds
        ("26_where_clause", r#"
trait Printable { fn len(self) -> i32 }
trait Measurable { fn weight(self) -> i32 }
struct Doc { n: i32 }
impl Printable for Doc { fn len(self) -> i32 { self.n } }
impl Measurable for Doc { fn weight(self) -> i32 { self.n + 1 } }
fn score<T>(d: T) -> i32 where T: Printable + Measurable { d.len() + d.weight() }
pub fn main() -> i32 { score(Doc { n: 5 }) }
"#),
        // 27. `impl Trait` in argument position
        ("27_impl_trait_arg", r#"
trait ReadVal { fn get(self) -> i32 }
struct Cell { v: i32 }
impl ReadVal for Cell { fn get(self) -> i32 { self.v } }
fn use_val(x: impl ReadVal) -> i32 { x.get() }
pub fn main() -> i32 { use_val(Cell { v: 15 }) }
"#),
        // 28. `impl Trait` in return position
        ("28_impl_trait_ret", r#"
trait ReadVal { fn get(self) -> i32 }
struct Cell { v: i32 }
impl ReadVal for Cell { fn get(self) -> i32 { self.v } }
fn make_val(v: i32) -> impl ReadVal { Cell { v: v } }
pub fn main() -> i32 { make_val(15).get() }
"#),
        // 29. Borrowed `dyn Trait` (`PgTlsConnector` / `WriteTraceHook` object-safe shape)
        ("29_borrowed_dyn", r#"
trait Hook { fn on_write(self, bytes: i32) -> i32 }
struct LogHook { mult: i32 }
impl Hook for LogHook { fn on_write(self, bytes: i32) -> i32 { bytes * self.mult } }
fn run_hook(h: dyn Hook, n: i32) -> i32 { h.on_write(n) }
pub fn main() -> i32 { run_hook(LogHook { mult: 3 }, 7) }
"#),
        // 30. Owned `Box<dyn Trait>` (`Box<dyn CapabilityProvider>` shape)
        ("30_boxed_dyn", r#"
trait Provider { fn fetch(self, key: i32) -> i32 }
struct StaticProv { base: i32 }
impl Provider for StaticProv { fn fetch(self, key: i32) -> i32 { self.base + key } }
fn query(p: Box<dyn Provider>, k: i32) -> i32 { p.fetch(k) }
pub fn main() -> i32 {
    let p: Box<dyn Provider> = Box.new(StaticProv { base: 10 })
    query(p, 5)
}
"#),
    ];

    let mut failures = Vec::new();
    for (name, src) in shapes {
        let diags = check_all(src);
        if !diags.is_empty() {
            failures.push(format!("{name}: {diags:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{}/30 trait shapes failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn accept_refuse_pairs_cover_every_trait_rule() {
    // Supertrait cycle refused
    assert_refuse("supertrait_cycle", r#"
trait A: B { fn a(self) -> i32 }
trait B: A { fn b(self) -> i32 }
"#, Some("E0318"));

    // Unknown method in impl refused
    assert_refuse("unknown_impl_method", r#"
trait T { fn a(self) -> i32 }
struct S {}
impl T for S { fn a(self) -> i32 { 1 } fn extra(self) -> i32 { 2 } }
"#, Some("E0318"));

    // Param count mismatch refused
    assert_refuse("param_count_mismatch", r#"
trait T { fn a(self, x: i32) -> i32 }
struct S {}
impl T for S { fn a(self) -> i32 { 1 } }
"#, Some("E0309"));

    // Param mode mismatch refused
    assert_refuse("param_mode_mismatch", r#"
trait T { fn a(mut self) -> i32 }
struct S {}
impl T for S { fn a(self) -> i32 { 1 } }
"#, Some("E0301"));

    // Assoc type bound violation refused
    assert_refuse("assoc_type_bound_fail", r#"
trait Mark {}
trait Holder { type T: Mark fn get(self) -> i32 }
struct Plain {}
struct S {}
impl Holder for S { type T = Plain fn get(self) -> i32 { 0 } }
"#, Some("E0318"));

    // GAT arity mismatch refused
    assert_refuse("gat_arity_mismatch", r#"
trait Fam { type Slot<T> fn k(self) -> i32 }
struct S {}
impl Fam for S { type Slot<A, B> = i32 fn k(self) -> i32 { 0 } }
"#, Some("E0309"));

    // Generic impl vs concrete impl overlap refused
    assert_refuse("generic_concrete_overlap", r#"
trait T { fn f(self) -> i32 }
struct Wrap<A> { v: A }
impl<A> T for Wrap<A> { fn f(self) -> i32 { 1 } }
impl T for Wrap<i32> { fn f(self) -> i32 { 2 } }
"#, Some("E0316"));

    // Generic trait arg overlap refused
    assert_refuse("generic_trait_arg_overlap", r#"
trait Conv<A> { fn c(self, x: A) -> i32 }
struct S {}
impl<A> Conv<A> for S { fn c(self, x: A) -> i32 { 1 } }
impl Conv<i32> for S { fn c(self, x: i32) -> i32 { 2 } }
"#, Some("E0316"));

    // Non-object-safe supertrait makes subtrait non-object-safe
    assert_refuse("non_object_safe_supertrait", r#"
trait Base { fn make() -> i32 }
trait Sub: Base { fn ok(self) -> i32 }
fn f(x: Box<dyn Sub>) -> i32 { 0 }
"#, Some("E0311"));

    // Non-object-safe Self param refused
    assert_refuse("non_object_safe_self_param", r#"
trait EqLike { fn same(self, other: Self) -> bool }
fn f(x: dyn EqLike) -> bool { false }
"#, Some("E0311"));

    // Non-object-safe GAT refused
    assert_refuse("non_object_safe_gat", r#"
trait Fam { type Slot<T> fn k(self) -> i32 }
fn f(x: dyn Fam) -> i32 { 0 }
"#, Some("E0311"));

    // Concrete impl of Send-bounded trait for MutPtr holder refused
    assert_refuse("concrete_non_send_impl", r#"
@!trusted
trait Worker: Send { fn run(self) -> i32 }
struct RawHolder { p: MutPtr<i32> }
impl Worker for RawHolder { fn run(self) -> i32 { 0 } }
"#, Some("E0425"));

    // Accept control: non-overlapping generic trait impls with conditional bound
    assert_accept("disjoint_generic_trait_conditional_accept", r#"
trait Show { fn show(self) -> i32 }
trait PairConv<A> { fn conv(self, x: A) -> i32 }
struct S {}
impl<A: Show> PairConv<A> for S { fn conv(self, x: A) -> i32 { x.show() } }
struct Num { n: i32 }
impl Show for Num { fn show(self) -> i32 { self.n } }
pub fn main() -> i32 { S {}.conv(Num { n: 5 }) }
"#);

    // Assoc const type mismatch refused (proves Bag.CAP is actually typed as i32, not Ty::Error!)
    assert_refuse("assoc_const_wrong_type", r#"
trait Cap { const CAP: i32 = 16 fn get(self) -> i32 }
struct Bag { v: i32 }
impl Cap for Bag { fn get(self) -> i32 { self.v } }
pub fn bad() -> bool { Bag.CAP }
"#, Some("E0301"));

    // Unknown assoc const refused with E0306
    assert_refuse("assoc_const_missing", r#"
trait Cap { const CAP: i32 = 16 fn get(self) -> i32 }
struct Bag { v: i32 }
impl Cap for Bag { fn get(self) -> i32 { self.v } }
pub fn bad() -> i32 { Bag.MISSING }
"#, Some("E0306"));

    // Ambiguous assoc const from two traits refused with E0317
    assert_refuse("assoc_const_ambiguous", r#"
trait A { const K: i32 = 1 fn a(self) -> i32 }
trait B { const K: i32 = 2 fn b(self) -> i32 }
struct S {}
impl A for S { fn a(self) -> i32 { 1 } }
impl B for S { fn b(self) -> i32 { 2 } }
pub fn bad() -> i32 { S.K }
"#, Some("E0317"));

    // Opaque `-> impl Trait` hides concrete fields (direct call and local binding)
    assert_refuse("opaque_return_hides_field_direct", r#"
trait ReadVal { fn get(self) -> i32 }
struct One { v: i32 }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
pub fn bad() -> i32 { make(1).v }
"#, Some("E0306"));

    assert_refuse("opaque_return_hides_field_local", r#"
trait ReadVal { fn get(self) -> i32 }
struct One { v: i32 }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
pub fn bad() -> i32 {
    let x = make(1)
    x.v
}
"#, Some("E0306"));

    // Opaque `-> impl Trait` hides inherent methods outside declared trait bounds
    assert_refuse("opaque_return_hides_inherent_method", r#"
trait ReadVal { fn get(self) -> i32 }
struct One { v: i32 }
impl One { fn secret(self) -> i32 { self.v } }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
pub fn bad() -> i32 { make(1).secret() }
"#, Some("E0310"));

    // Opaque `-> impl Trait` exposes trait methods even when caller precedes producer
    assert_accept("opaque_return_trait_method_reverse_order", r#"
trait BaseVal { fn base(self) -> i32 }
trait ReadVal: BaseVal { fn get(self) -> i32 }
pub fn call_first() -> i32 {
    let x = make(7)
    x.get() + x.base()
}
struct One { v: i32 }
impl BaseVal for One { fn base(self) -> i32 { self.v + 1 } }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
"#);

    // Round 2 review regressions (#252):
    assert_refuse("generic_impl_non_send_rejected", r#"
@!trusted
trait Worker: Send { fn run(self) -> i32 }
struct RawWrap<T> { p: MutPtr<i32>, inner: T }
impl<T> Worker for RawWrap<T> { fn run(self) -> i32 { 0 } }
"#, Some("E0425"));

    assert_refuse("dyn_coerce_non_send_rejected", r#"
@!trusted
trait SendTask: Send { fn run(self) -> i32 }
struct Bad { p: MutPtr<i32> }
impl SendTask for Bad { fn run(self) -> i32 { 0 } }
pub fn bad(p: MutPtr<i32>) -> i32 {
    let b = Bad { p: p }
    let d: dyn SendTask = b
    d.run()
}
"#, Some("E0425"));

    assert_accept("box_new_generic_send_bound_accepted", r#"
trait SendWork: Send { fn run(self) -> i32 }
fn box_generic<T: SendWork>(take x: T) -> Box<dyn SendWork> {
    Box.new(x)
}
"#);

    assert_refuse("impl_param_type_mismatch", r#"
trait T { fn f(self, x: i32) -> i32 }
struct S {}
impl T for S { fn f(self, x: bool) -> i32 { 0 } }
"#, Some("E0301"));

    assert_refuse("impl_return_type_mismatch", r#"
trait T { fn f(self) -> i32 }
struct S {}
impl T for S { fn f(self) -> bool { true } }
"#, Some("E0301"));

    assert_refuse("impl_extra_effect", r#"
trait T { fn f(self) -> i32 }
struct S {}
impl T for S { fn f(self) -> i32 uses { Clock } { 0 } }
"#, Some("E0315"));

    assert_refuse("impl_unknown_assoc_type", r#"
trait T { fn f(self) -> i32 }
struct S {}
impl T for S { type Surprise = i32 fn f(self) -> i32 { 0 } }
"#, Some("E0318"));

    assert_refuse("impl_unknown_assoc_const", r#"
trait T { fn f(self) -> i32 }
struct S {}
impl T for S { const EXTRA: i32 = 7 fn f(self) -> i32 { 0 } }
"#, Some("E0318"));

    assert_refuse("impl_assoc_const_wrong_type", r#"
trait T { const CAP: i32 = 4 fn f(self) -> i32 }
struct S {}
impl T for S { const CAP: bool = true fn f(self) -> i32 { 0 } }
"#, Some("E0301"));

    assert_refuse("object_safety_via_type_alias_refused", r#"
trait NonSafe { fn make() -> i32 }
type Alias = NonSafe
fn take_obj(x: dyn Alias) -> i32 { 0 }
"#, Some("E0311"));

    assert_refuse("const_generic_expr_type_arg_mismatch", r#"
struct Ring<T, const N: usize> { buf: [T; N] }
fn bad<const N: usize>(r: Ring<f32, N + 1>) -> Ring<f32, N + 2> { r }
"#, Some("E0301"));

    assert_refuse("const_generic_coeff_over_u32_max", r#"
struct Big<const N: usize> { buf: [i32; (100000 * N) * 100000] }
"#, Some("E0320"));

    assert_refuse("missing_assoc_const_on_type_param", r#"
trait Left { const N: i32 = 11 fn get(self) -> i32 }
fn bad_missing<T: Left>(x: T) -> i32 { T.NOPE }
"#, Some("E0306"));

    assert_refuse("opaque_return_rejects_concrete_let_annotation", r#"
trait ReadVal { fn get(self) -> i32 }
struct One { v: i32 }
impl ReadVal for One { fn get(self) -> i32 { self.v } }
fn make(v: i32) -> impl ReadVal { One { v: v } }
pub fn bad() -> i32 {
    let x: One = make(1)
    x.get()
}
"#, Some("E0301"));
}
