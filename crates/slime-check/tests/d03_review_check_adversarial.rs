//! Independent blind adversarial checker tests for D03:
//! user iterators, lending view safety, `yield` generators, labelled `break`/`continue`,
//! closures (own/lend/mut/boxed/generic/effects/fn-ptr), `sort_by_key`, and `@gpu` refusals.

use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module_for_target, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{src}\n{:?}",
        parsed.diagnostics.into_vec()
    );
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected hir errors:\n{src}\n{:?}",
        hir.diagnostics.into_vec()
    );
    check_module_for_target(&hir, PointerWidth::W64)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn assert_ok(label: &str, src: &str) {
    let errs = check(src);
    assert!(errs.is_empty(), "{label}: expected ok, got {errs:#?}");
}

fn assert_err(label: &str, src: &str) -> Vec<Diagnostic> {
    let errs = check(src);
    assert!(!errs.is_empty(), "{label}: expected checker error, got OK:\n{src}");
    errs
}

// ---------------------------------------------------------------------------
// 1. User iterators and lending views
// ---------------------------------------------------------------------------

#[test]
fn non_iterable_user_type_is_rejected() {
    let src = r#"
@copy
struct NotAnIter { x: i32 }
fn f() {
    let n = NotAnIter { x: 1i32 }
    for v in n {
        let _ = v
    }
}
"#;
    let errs = assert_err("non_iterable_user_type", src);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0322")), "{errs:#?}");
}

#[test]
fn scalar_and_bool_are_rejected_in_for() {
    for (label, src) in [
        ("for_over_i32", "fn f() { for x in 42i32 { let _ = x } }"),
        ("for_over_bool", "fn f() { for x in true { let _ = x } }"),
    ] {
        let errs = assert_err(label, src);
        assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0322")), "{errs:#?}");
    }
}

#[test]
fn unrelated_trait_named_next_should_not_make_type_iterable() {
    let src = r#"
trait Stepper {
    fn next(mut self) -> Option<i32>
}
@copy
struct Counter { cur: i32 }
impl Stepper for Counter {
    fn next(mut self) -> Option<i32> {
        if self.cur > 0i32 {
            self.cur -= 1i32
            Some(self.cur)
        } else {
            None
        }
    }
}
fn f() -> i32 {
    let c = Counter { cur: 3i32 }
    let mut s = 0i32
    for v in c {
        s += v
    }
    s
}
"#;
    // Counter does NOT implement Iterator or LendingIterator, only unrelated `Stepper`.
    let _ = assert_err("unrelated_trait_next", src);
}

#[test]
fn lending_iterator_structural_mutation_and_view_escape_rejected() {
    let mutate_during = r#"
trait Iterator<T> {
    fn next(mut self) -> Option<T>
}
struct BufIter {
    data: Vec<i32>,
    idx: usize,
}
impl Iterator<view [i32]> for BufIter {
    fn next(mut self) -> Option<view [i32]> {
        if self.idx >= self.data.len() {
            return None
        }
        let i = self.idx
        self.idx += 1usize
        Some(self.data[i..i + 1usize])
    }
}
fn f() {
    let mut it = BufIter { data: Vec.new(), idx: 0usize }
    it.data.push(1i32)
    for w in it {
        let _ = w.len()
        it.data.push(2i32)
    }
}
"#;
    let _ = assert_err("lending_iter_structural_mutation", mutate_during);

    let escape_view = r#"
trait Iterator<T> {
    fn next(mut self) -> Option<T>
}
struct BufIter {
    data: Vec<i32>,
    idx: usize,
}
impl Iterator<view [i32]> for BufIter {
    fn next(mut self) -> Option<view [i32]> {
        if self.idx >= self.data.len() {
            return None
        }
        let i = self.idx
        self.idx += 1usize
        Some(self.data[i..i + 1usize])
    }
}
fn bad() -> view [i32] {
    let mut it = BufIter { data: Vec.new(), idx: 0usize }
    it.data.push(1i32)
    for w in it {
        return w
    }
    it.data[0usize..0usize]
}
"#;
    let _ = assert_err("lending_iter_view_escape", escape_view);
}

// ---------------------------------------------------------------------------
// 2. Yield generators
// ---------------------------------------------------------------------------

#[test]
fn yield_invalid_contexts_rejected() {
    let in_regular = "fn f() -> i32 { yield 1i32; 0i32 }";
    let errs = assert_err("yield_in_regular_fn", in_regular);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0314")), "{errs:#?}");

    let wrong_ty = r#"
fn g() -> Iter<i32> {
    yield "nope"
}
"#;
    let _ = assert_err("yield_wrong_type", wrong_ty);

    let in_closure_inside_gen = r#"
fn g() -> Iter<i32> {
    let f = || { yield 1i32 }
    f()
}
"#;
    let _ = assert_err("yield_inside_closure", in_closure_inside_gen);

    let in_defer = r#"
fn g() -> Iter<i32> {
    defer { yield 1i32 }
    yield 2i32
}
"#;
    let _ = assert_err("yield_inside_defer", in_defer);

    let in_gpu = r#"
@gpu(compute)
fn k(buf: mut [f32], gid: u32) {
    yield buf[gid]
}
"#;
    let errs = assert_err("yield_in_gpu", in_gpu);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{errs:#?}");
}

// ---------------------------------------------------------------------------
// 3. Labelled break / continue
// ---------------------------------------------------------------------------

#[test]
fn labelled_break_continue_invalid_cases_rejected() {
    let unknown_break = "fn f() { loop { break 'nope } }";
    assert_err("unknown_break_label", unknown_break);

    let unknown_cont = "fn f() { loop { continue 'nope } }";
    assert_err("unknown_continue_label", unknown_cont);

    let across_closure = r#"
fn f() {
    'outer: loop {
        let g = || { break 'outer }
        g()
        break 'outer
    }
}
"#;
    assert_err("break_across_closure", across_closure);

    let val_on_for = r#"
fn f() {
    'outer: for i in 0i32..3i32 {
        break 'outer i
    }
}
"#;
    assert_err("break_value_on_for", val_on_for);

    let val_on_while = r#"
fn f() {
    'outer: while true {
        break 'outer 7i32
    }
}
"#;
    assert_err("break_value_on_while", val_on_while);

    let mismatched_vals = r#"
fn f(c: bool) -> i32 {
    'outer: loop {
        if c { break 'outer 1i32 }
        break 'outer "str"
    }
}
"#;
    assert_err("mismatched_break_values", mismatched_vals);

    let missing_val = r#"
fn f(c: bool) -> i32 {
    'outer: loop {
        if c { break 'outer }
        break 'outer 1i32
    }
}
"#;
    assert_err("missing_break_value", missing_val);

    let defer_escape = r#"
fn f() {
    'outer: loop {
        defer {
            break 'outer
        }
        break 'outer
    }
}
"#;
    assert_err("break_out_of_defer", defer_escape);

    let gpu_outer_break = r#"
@gpu(compute)
fn k(buf: mut [f32], gid: u32) {
    'outer: for i in 0u32..4u32 {
        for j in 0u32..4u32 {
            if i + j == gid {
                break 'outer
            }
        }
    }
    buf[gid] = 1.0f32
}
"#;
    let errs = assert_err("gpu_outer_break", gpu_outer_break);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{errs:#?}");

    let gpu_outer_cont = r#"
@gpu(compute)
fn k(buf: mut [f32], gid: u32) {
    'outer: for i in 0u32..4u32 {
        for j in 0u32..4u32 {
            if j == gid {
                continue 'outer
            }
        }
    }
    buf[gid] = 1.0f32
}
"#;
    let errs = assert_err("gpu_outer_continue", gpu_outer_cont);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{errs:#?}");

    // View escaping via `x = break 'outer view_val` (Assign stmt, not Let/Expr).
    let view_escape_assign = r#"
fn bad() -> view [i32] {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1i32)
    let mut out = xs[0usize..0usize]
    'outer: loop {
        let mut local_v: Vec<i32> = Vec.new()
        local_v.push(2i32)
        loop {
            out = break 'outer local_v[0usize..1usize]
        }
    }
    out
}
"#;
    let _ = assert_err("view_escape_via_assign_labelled_break", view_escape_assign);
}

#[test]
fn labelled_break_linear_leak_rejected() {
    let leak_on_outer_break = r#"
@linear
struct Token { id: i32 }
fn drop_tok(take t: Token) { let _ = t.id }
fn f(c: bool) {
    'outer: for i in 0i32..3i32 {
        let t = Token { id: i }
        loop {
            if c {
                break 'outer
            }
            drop_tok(take t)
            break
        }
    }
}
"#;
    assert_err("linear_leak_on_labelled_break", leak_on_outer_break);

    let leak_on_outer_cont = r#"
@linear
struct Token { id: i32 }
fn drop_tok(take t: Token) { let _ = t.id }
fn f(c: bool) {
    'outer: for i in 0i32..3i32 {
        let t = Token { id: i }
        loop {
            if c {
                continue 'outer
            }
            drop_tok(take t)
            break
        }
    }
}
"#;
    assert_err("linear_leak_on_labelled_continue", leak_on_outer_cont);
}

// ---------------------------------------------------------------------------
// 4. Closures: own / lend / mut / boxed / generic / effects / fn-ptr / GPU
// ---------------------------------------------------------------------------

#[test]
fn closure_kind_mutability_and_move_checks() {
    // Fn cannot mutate via assignment, push, or nested closure.
    let fn_mut_assign = r#"
fn f() {
    let mut n = 0i32
    let cb: Fn(i32) -> i32 = |x| { n += x; n }
    let _ = cb(1i32)
}
"#;
    assert_err("fn_mut_assign", fn_mut_assign);

    let fn_mut_push = r#"
fn f() {
    let mut xs: Vec<i32> = Vec.new()
    let cb: Fn(i32) -> usize = |x| { xs.push(x); xs.len() }
    let _ = cb(1i32)
}
"#;
    assert_err("fn_mut_push", fn_mut_push);

    // FnMut on immutable binding or immutable struct field must fail.
    let immut_fnmut = r#"
fn f() {
    let mut n = 0i32
    let cb: FnMut(i32) -> i32 = |x| { n += x; n }
    let _ = cb(1i32)
}
"#;
    assert_err("immut_fnmut_local", immut_fnmut);

    let immut_field_fnmut = r#"
struct Counter {
    step: FnMut(i32) -> i32,
}
fn f() {
    let mut n = 0i32
    let c = Counter { step: |x| { n += x; n } }
    let _ = c.step(1i32)
}
"#;
    assert_err("immut_fnmut_field", immut_field_fnmut);

    // FnOnce called twice must fail; FnOnce through view must fail.
    let fnonce_twice = r#"
fn f() {
    let s = String.from("hi")
    let cb: FnOnce() -> usize = || s.len()
    let _ = cb()
    let _ = cb()
}
"#;
    assert_err("fnonce_called_twice", fnonce_twice);

    let fnonce_view = r#"
fn call_view(cb: view FnOnce() -> i32) -> i32 {
    cb()
}
"#;
    assert_err("fnonce_called_through_view", fnonce_view);

    // Use of moved non-Copy local after stored closure captures it.
    let use_after_capture_move = r#"
fn f() -> usize {
    let s = String.from("owned")
    let cb: Fn() -> usize = || s.len()
    let _ = cb()
    s.len()
}
"#;
    assert_err("use_after_closure_move", use_after_capture_move);

    // Non-capturing closure coerced to plain fn pointer is valid; capturing closure is NOT.
    let fn_ptr_ok = r#"
fn take_fp(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }
fn f() -> i32 {
    let x = 99i32
    // Parameter `x` shadows outer `x`; closure stays non-capturing.
    take_fp(|x| x + 1i32, 41i32)
}
"#;
    assert_ok("shadowed_non_capturing_fn_ptr", fn_ptr_ok);

    let fn_ptr_escape_capture = r#"
fn make_fp(k: i32) -> fn(i32) -> i32 {
    |x| x + k
}
"#;
    assert_err("capturing_closure_as_returned_fn_ptr", fn_ptr_escape_capture);

    // Subtyping: Fn -> FnMut -> FnOnce allowed; reverse forbidden.
    let subtype_ok = r#"
fn take_once(take f: FnOnce(i32) -> i32) -> i32 { f(1i32) }
fn f() -> i32 {
    let k = 10i32
    let cb: Fn(i32) -> i32 = |x| x + k
    take_once(cb)
}
"#;
    assert_ok("fn_subtype_to_fnonce", subtype_ok);

    let subtype_bad = r#"
fn take_fn(f: Fn(i32) -> i32) -> i32 { f(1i32) }
fn f() -> i32 {
    let mut k = 10i32
    let mut cb: FnMut(i32) -> i32 = |x| { k += x; k }
    take_fn(cb)
}
"#;
    assert_err("fnmut_rejected_where_fn_expected", subtype_bad);

    let once_to_mut_bad = r#"
fn take_mut(mut f: FnMut(i32) -> i32) -> i32 { f(1i32) }
fn f() -> i32 {
    let s = String.from("hi")
    let cb: FnOnce(i32) -> i32 = |x| x + s.len().to_i32()
    take_mut(cb)
}
"#;
    assert_err("fnonce_rejected_where_fnmut_expected", once_to_mut_bad);
}

#[test]
fn closure_effects_and_order_independence() {
    let missing_cap_on_call = r#"
capability Audit {
    fn log(v: i32)
}
fn run(cb: Fn(i32) -> i32 uses { Audit }) -> i32 {
    cb(5i32)
}
"#;
    assert_err("effectful_closure_called_without_cap", missing_cap_on_call);

    let effectful_passed_as_pure = r#"
capability Audit {
    fn log(v: i32)
}
fn apply(cb: Fn(i32) -> i32) -> i32 {
    cb(1i32)
}
fn f() -> i32 uses { Audit } {
    let cb: Fn(i32) -> i32 uses { Audit } = |x| { Audit.log(x); x }
    apply(cb)
}
"#;
    assert_err("effectful_closure_passed_as_pure", effectful_passed_as_pure);

    let subset_ok = r#"
capability Audit {
    fn log(v: i32)
}
fn apply(cb: Fn(i32) -> i32 uses { Audit }) -> i32 uses { Audit } {
    cb(7i32)
}
fn f() -> i32 uses { Audit } {
    let k = 3i32
    let pure_cb: Fn(i32) -> i32 = |x| x + k
    apply(pure_cb)
}
"#;
    assert_ok("pure_closure_passed_as_effectful", subset_ok);

    let order_independent = r#"
capability A { fn a() }
capability B { fn b() }
fn take_ab(cb: Fn() -> i32 uses { A, B }) -> i32 uses { A, B } { cb() }
fn f() -> i32 uses { A, B } {
    let cb: Fn() -> i32 uses { B, A } = || { B.b(); A.a(); 1i32 }
    take_ab(cb)
}
"#;
    assert_ok("closure_effects_order_independent", order_independent);

    let subset_missing_one = r#"
capability A { fn a() }
capability B { fn b() }
fn take_a(cb: Fn() -> i32 uses { A }) -> i32 uses { A } { cb() }
fn f() -> i32 uses { A, B } {
    let cb: Fn() -> i32 uses { A, B } = || { A.a(); B.b(); 1i32 }
    take_a(cb)
}
"#;
    assert_err("closure_effects_missing_one_cap", subset_missing_one);
}

#[test]
fn boxed_closure_no_alloc_and_gpu_and_shared_rejected() {
    let no_alloc_box = r#"
@no_alloc
fn f() -> i32 {
    let k = 5i32
    let cb: Box<Fn(i32) -> i32> = Box.new(|x| x + k)
    cb(1i32)
}
"#;
    assert_err("boxed_closure_in_no_alloc", no_alloc_box);

    let gpu_cap = r#"
@gpu(compute)
fn k(buf: mut [f32], gid: u32) {
    let bias = 1.0f32
    let cb: Fn(f32) -> f32 = |x| x + bias
    buf[gid] = cb(buf[gid])
}
"#;
    let errs = assert_err("gpu_capturing_closure", gpu_cap);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{errs:#?}");

    let gpu_boxed = r#"
@gpu(compute)
fn k(buf: mut [f32], gid: u32) {
    let cb: Box<Fn(f32) -> f32> = Box.new(|x| x)
    buf[gid] = cb(buf[gid])
}
"#;
    let errs = assert_err("gpu_boxed_closure", gpu_boxed);
    assert!(errs.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{errs:#?}");

    let shared_fnmut = r#"
fn f() {
    let mut n = 0i32
    let cb: FnMut(i32) -> i32 = |x| { n += x; n }
    let _ = Shared.new(cb)
}
"#;
    assert_err("shared_fnmut_rejected", shared_fnmut);
}

#[test]
fn sort_by_key_rejects_unorderable_key_and_effectful_key() {
    let bad_key = r#"
@copy
struct Pair { a: i32, b: i32 }
fn f() {
    let mut xs: Vec<Pair> = Vec.new()
    xs.push(Pair { a: 1i32, b: 2i32 })
    xs.sort_by_key(|p| p)
}
"#;
    assert_err("sort_by_key_struct_rejected", bad_key);

    let fx_key = r#"
capability Audit { fn log(v: i32) }
fn f() uses { Audit } {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(2i32)
    xs.push(1i32)
    xs.sort_by_key(|x| { Audit.log(x); x })
}
"#;
    let _ = assert_err("sort_by_key_effectful_rejected", fx_key);
}

#[test]
fn closure_with_no_captures_ok_in_no_alloc_as_fn_ptr() {
    let src = r#"
@no_alloc
fn apply(f: fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}
@no_alloc
fn run() -> i32 {
    apply(|x| x * 3i32 + 1i32, 10i32)
}
"#;
    assert_ok("no_alloc_fn_ptr_closure", src);
}

#[test]
fn generic_fn_closure_in_no_alloc_ok() {
    let src = r#"
@no_alloc
fn apply_g<F: Fn(i32) -> i32>(f: F, x: i32) -> i32 {
    f(x)
}
@no_alloc
fn run(bias: i32) -> i32 {
    apply_g(|x| x + bias, 20i32)
}
"#;
    assert_ok("generic_fn_closure_in_no_alloc", src);
}
