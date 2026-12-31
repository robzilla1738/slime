//! D03 failing-first proof tests (checker-level).
//! Covers passing controls on baseline `ee3fffaf` and D03 gaps for:
//! - user types implementing `Iterator` / lending view iterators in `for`
//! - `yield` generator functions (proposed) and GPU refusal
//! - labelled `break` / `continue` validation
//! - closures: `Fn`/`FnMut`/`FnOnce` ownership, lending, mutation, coercion,
//!   effects in closure types, `Box<Fn*>`, generic `F: Fn*` bounds, GPU refusal.

use slime_check::check_module_for_target;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn all_error_codes(src: &str) -> Vec<(Option<&'static str>, String)> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return parsed
            .diagnostics
            .as_slice()
            .iter()
            .filter(|d| d.is_error())
            .map(|d| (d.code.map(|c| c.as_str()), d.message.clone()))
            .collect();
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module_for_target(&hir, slime_check::PointerWidth::W64);
    hir.diagnostics
        .as_slice()
        .iter()
        .chain(checked.diagnostics.as_slice().iter())
        .filter(|d| d.is_error())
        .map(|d| (d.code.map(|c| c.as_str()), d.message.clone()))
        .collect()
}

#[test]
fn sort_by_key_checks_array_and_slice_access_and_keys() {
    assert_has_code(
        "array_read_only",
        "pub fn main() { let a = [3, 1]; a.sort_by_key(|x| x) }",
        "E0405",
    );
    assert_has_code(
        "slice_shared_despite_mutable_binding",
        "pub fn main() { let mut a = [3, 1]; let mut s = a[0usize..2usize]; s.sort_by_key(|x| x) }",
        "E0405",
    );
    assert_has_code(
        "slice_effectful_key",
        "pub fn main() { let mut a = [3, 1]; let mut s = a.as_mut_slice(); s.sort_by_key(|x| { println(x.to_string()); x }) }",
        "E0315",
    );
    assert_has_code(
        "array_non_ord",
        "struct Key { x: i32 }\npub fn main() { let mut a = [3, 1]; a.sort_by_key(|x| Key { x: x }) }",
        "E0301",
    );
}

fn assert_ok(label: &str, src: &str) {
    let errs = all_error_codes(src);
    assert!(errs.is_empty(), "{label} expected OK, got: {errs:?}\nsrc:\n{src}");
}

fn assert_has_code(label: &str, src: &str, code: &str) {
    let errs = all_error_codes(src);
    assert!(
        errs.iter().any(|(c, _)| *c == Some(code)),
        "{label} expected {code}, got: {errs:?}\nsrc:\n{src}"
    );
}

#[test]
fn d03_passing_controls() {
    assert_ok(
        "control_for_array_and_range",
        r#"
fn sum_all(xs: [i32; 4]) -> i32 {
    let mut s = 0i32
    for x in xs { s += x }
    for i in 0i32..4i32 { s += i }
    s
}
"#,
    );

    assert_ok(
        "control_capturing_closure_in_struct_field",
        r#"
struct Btn { on_click: Fn(i32) -> i32 }
fn run(bias: i32) -> i32 {
    let btn = Btn { on_click: |x| x + bias }
    btn.on_click(7i32)
}
"#,
    );

    assert_has_code(
        "control_fn_rejects_mut_capture",
        r#"
fn f() {
    let mut n = 0i32
    let cb: Fn(i32) -> i32 = |x| { n = n + x; n }
    let _ = cb(1i32)
}
"#,
        "E0405",
    );

    assert_has_code(
        "control_gpu_rejects_stored_closure",
        r#"
@gpu(compute)
pub fn k(cb: Fn(i32) -> i32) {}
"#,
        "E0510",
    );
}

#[test]
fn d03_proof_user_iterator_and_lending_safety() {
    // User struct implementing `next(mut self) -> Option<i64>` used directly in `for`.
    assert_ok(
        "user_iter_for_loop",
        r#"
@copy
struct Counter { cur: i64, end: i64 }
impl Counter {
    fn next(mut self) -> Option<i64> {
        if self.cur >= self.end { return None }
        let v = self.cur
        self.cur += 1i64
        Some(v)
    }
}
fn sum_counter() -> i64 {
    let c = Counter { cur: 0i64, end: 5i64 }
    let mut total = 0i64
    for x in c {
        total += x
    }
    total
}
"#,
    );

    // Non-iterable user struct must fail check with E0322.
    assert_has_code(
        "non_iter_struct_rejected",
        r#"
struct NotIter { v: i32 }
fn bad(n: NotIter) {
    for _ in n {}
}
"#,
        "E0322",
    );

    // Mutating backing owner while holding a yielded view must fail.
    assert_has_code(
        "lending_iter_mut_while_view_live",
        r#"
struct LineIter { src: String, pos: usize }
impl LineIter {
    fn next(mut self) -> Option<str> from self {
        if self.pos >= self.src.len() { return None }
        let s = self.src.as_str()
        self.pos = self.src.len()
        Some(s)
    }
}
fn bad(mut it: LineIter) -> usize {
    let first = it.next()
    it.src.push_str("!")
    match first {
        Some(s) => s.len(),
        None => 0usize,
    }
}
"#,
        "E0404",
    );
}

#[test]
fn d03_proof_labelled_loops_check() {
    assert_ok(
        "labelled_for_while_loop",
        r#"
fn search() -> i32 {
    let mut out = 0i32
    'outer: for i in 0i32..5i32 {
        for j in 0i32..5i32 {
            if j == 2i32 { continue 'outer }
            if i == 3i32 {
                out = i * 10i32 + j
                break 'outer
            }
        }
    }
    let val = 'blk: loop {
        loop {
            break 'blk 42i32
        }
    }
    out + val
}
"#,
    );

    assert_has_code(
        "unknown_label_rejected",
        r#"
fn bad() {
    'outer: loop {
        break 'missing
    }
}
"#,
        "E0314",
    );

    assert_has_code(
        "value_break_to_while_rejected",
        r#"
fn bad() {
    'w: while true {
        loop {
            break 'w 7i32
        }
    }
}
"#,
        "E0314",
    );
}

#[test]
fn d03_proof_yield_generator_check() {
    assert_ok(
        "yield_evens_check",
        r#"
fn evens(n: i64) -> Iter<i64> {
    for i in 0i64..n {
        if i % 2i64 == 0i64 {
            yield i
        }
    }
}
fn total() -> i64 {
    let mut s = 0i64
    for v in evens(10i64) {
        s += v
    }
    s
}
"#,
    );

    assert_has_code(
        "yield_in_gpu_rejected",
        r#"
@gpu(compute)
pub fn bad_gpu() -> Iter<i32> {
    yield 1i32
}
"#,
        "E0510",
    );
}

#[test]
fn d03_proof_closures_ownership_mutation_effects_boxed_generic() {
    // Owning non-Copy capture: moving String into returned closure prevents later use.
    assert_has_code(
        "closure_moves_string_double_use",
        r#"
fn bad() -> Fn() -> usize {
    let s = String.from("hi")
    let cb: Fn() -> usize = || s.len()
    let _ = s.len()
    cb
}
"#,
        "E0407",
    );

    // Calling FnMut on immutable binding must fail.
    assert_has_code(
        "fn_mut_immutable_binding_rejected",
        r#"
fn bad() -> i32 {
    let mut n = 0i32
    let cb: FnMut(i32) -> i32 = |d| { n += d; n }
    cb(1i32)
}
"#,
        "E0405",
    );

    // Fn coerces to FnMut and FnOnce; FnMut coerces to FnOnce.
    assert_ok(
        "closure_kind_coercion",
        r#"
fn take_mut(mut f: FnMut(i32) -> i32) -> i32 { f(1i32) }
fn take_once(take f: FnOnce(i32) -> i32) -> i32 { f(2i32) }
fn run(k: i32) -> i32 {
    let mut f: Fn(i32) -> i32 = |x| x + k
    let mut n = 0i32
    let mut fm: FnMut(i32) -> i32 = |x| { n += x; n }
    take_mut(mut f) + take_once(f) + take_once(fm)
}
"#,
    );

    // Effects in closure type: caller without capability must be rejected.
    assert_has_code(
        "closure_effect_missing_cap_rejected",
        r#"
fn run_io(f: Fn(i32) -> i32 uses { Fs }) -> i32 {
    f(1i32)
}
"#,
        "E0315",
    );

    assert_ok(
        "closure_effect_with_cap_accepted",
        r#"
fn run_io(f: Fn(i32) -> i32 uses { Fs }) -> i32 uses { Fs } {
    f(1i32)
}
"#,
    );

    // Boxed closures.
    assert_ok(
        "boxed_closure_types",
        r#"
fn wrap(k: i32, next: Box<Fn(i32) -> i32>) -> Box<Fn(i32) -> i32> {
    Box.new(|x| next(x) + k)
}
"#,
    );

    // Generic closure bound.
    assert_ok(
        "generic_closure_bound",
        r#"
fn retry<T, E, F: FnMut() -> Result<T, E>>(attempts: usize, mut op: F) -> Result<T, E> {
    let mut i = 1usize
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                if i >= attempts { return Err(e) }
                i += 1usize
            }
        }
    }
}
"#,
    );

    // GPU refuses FnMut, FnOnce, Box<Fn>, and effectful closure by name.
    assert_has_code(
        "gpu_refuses_fn_mut",
        r#"@gpu(compute) pub fn k(cb: FnMut(i32) -> i32) {}"#,
        "E0510",
    );
    assert_has_code(
        "gpu_refuses_box_fn",
        r#"@gpu(compute) pub fn k(cb: Box<Fn(i32) -> i32>) {}"#,
        "E0510",
    );
}

#[test]
fn d03_extra_edge_cases() {
    assert_has_code(
        "break_across_defer_rejected",
        r#"
fn bad() {
    'outer: loop {
        defer {
            break 'outer
        }
        break
    }
}
"#,
        "E0314",
    );

    assert_has_code(
        "continue_across_closure_rejected",
        r#"
fn bad() {
    'outer: loop {
        let f = || { continue 'outer }
        let _ = f
        break
    }
}
"#,
        "E0314",
    );

    assert_has_code(
        "gpu_refuses_outer_labelled_break",
        r#"
@gpu(compute)
pub fn bad() {
    'outer: for _ in 0i32..4i32 {
        for _ in 0i32..4i32 {
            break 'outer
        }
    }
}
"#,
        "E0510",
    );

    assert_has_code(
        "yield_outside_generator_rejected",
        r#"
fn bad() -> i32 {
    yield 1i32
    0i32
}
"#,
        "E0314",
    );

    assert_has_code(
        "yield_inside_closure_rejected",
        r#"
fn bad() -> Iter<i32> {
    let f = || { yield 1i32 }
    let _ = f
}
"#,
        "E0314",
    );

    assert_has_code(
        "sort_by_key_non_ord_rejected",
        r#"
struct Pair { a: i32, b: i32 }
fn bad(mut xs: Vec<i32>) {
    xs.sort_by_key(|x| Pair { a: x, b: x })
}
"#,
        "E0301",
    );

    assert_has_code(
        "fn_mut_struct_field_immutable_rejected",
        r#"
struct Btn { on_click: FnMut(i32) -> i32 }
fn bad(b: Btn) -> i32 {
    b.on_click(1i32)
}
"#,
        "E0405",
    );

    assert_has_code(
        "closure_effect_subset_reverse_rejected",
        r#"
fn take_pure(f: Fn(i32) -> i32) -> i32 { f(1i32) }
fn bad(f: Fn(i32) -> i32 uses { Fs }) -> i32 uses { Fs } {
    take_pure(f)
}
"#,
        "E0301",
    );

    assert_ok(
        "closure_effect_subset_pure_to_effectful_ok",
        r#"
fn take_io(f: Fn(i32) -> i32 uses { Fs }) -> i32 uses { Fs } { f(1i32) }
fn ok(f: Fn(i32) -> i32) -> i32 uses { Fs } {
    take_io(f)
}
"#,
    );
}

#[test]
fn d03_round2_review_regressions() {
    // #3a: yield inside defer rejected with E0314.
    assert_has_code(
        "yield_in_defer_rejected",
        r#"
fn bad() -> Iter<i32> {
    defer { yield 1i32 }
}
"#,
        "E0314",
    );

    // #5: non-Copy user iterator reused after `for` rejected with E0407.
    assert_has_code(
        "non_copy_user_iter_use_after_for",
        r#"
trait Iterator<T> { fn next(mut self) -> Option<T> }
struct Cur { data: String, cur: i32 }
impl Iterator<i32> for Cur {
    fn next(mut self) -> Option<i32> {
        if self.cur > 0i32 { return None }
        self.cur = 1i32
        Some(1i32)
    }
}
fn bad() -> usize {
    let c = Cur { data: String.from("hi"), cur: 0i32 }
    for v in c { let _ = v }
    c.data.len()
}
"#,
        "E0407",
    );

    // #6: reading outer Copy binding after boxed FnMut mutably captured it fails with E0407.
    assert_has_code(
        "fn_mut_copy_capture_read_after_rejected",
        r#"
fn bad() -> i32 {
    let mut n = 0i32
    let mut cb: FnMut(i32) -> i32 = |x| { n += x; n }
    let a = cb(5i32)
    let b = cb(3i32)
    a + b + n
}
"#,
        "E0407",
    );

    // #7: stored, chained, and generic yield generators rejected cleanly with E0510.
    assert_has_code(
        "stored_generator_rejected",
        r#"
fn nums(n: i32) -> Iter<i32> {
    for i in 0i32..n { yield i }
}
fn bad() {
    let g = nums(4i32)
    for x in g { let _ = x }
}
"#,
        "E0510",
    );
    assert_has_code(
        "chained_generator_rejected",
        r#"
fn nums(n: i32) -> Iter<i32> {
    for i in 0i32..n { yield i }
}
fn bad() -> i32 {
    nums(5i32).filter(|x| x > 1i32).sum()
}
"#,
        "E0510",
    );
    assert_has_code(
        "generic_generator_rejected",
        r#"
fn yield_all<T>(xs: Vec<T>) -> Iter<T> {
    for x in xs { yield x }
}
"#,
        "E0510",
    );

    // #8: double yield of non-Copy String rejected with E0407.
    assert_has_code(
        "double_yield_string_rejected",
        r#"
fn bad() -> Iter<String> {
    let s = String.from("hi")
    yield s
    yield s
}
"#,
        "E0407",
    );

    // #11: unrelated trait with `next` must NOT make a type iterable.
    assert_has_code(
        "unrelated_trait_next_rejected",
        r#"
trait Stepper { fn next(mut self) -> Option<i32> }
struct Counter { i: i32 }
impl Stepper for Counter {
    fn next(mut self) -> Option<i32> { None }
}
fn bad(c: Counter) {
    for v in c { let _ = v }
}
"#,
        "E0322",
    );

    // #12: effectful sort_by_key closure rejected with E0315.
    assert_has_code(
        "sort_by_key_effectful_rejected",
        r#"
fn bad(mut xs: Vec<i32>) uses { Console } {
    xs.sort_by_key(|x| { println(x.to_string()); x })
}
"#,
        "E0315",
    );

    // Minor B: order-insensitive closure effect row equality.
    assert_ok(
        "closure_effect_order_insensitive",
        r#"
fn take_ab(f: Fn(i32) -> i32 uses { Fs, Net }) -> i32 uses { Fs, Net } { f(1i32) }
fn ok(f: Fn(i32) -> i32 uses { Net, Fs }) -> i32 uses { Fs, Net } {
    take_ab(f)
}
"#,
    );
}
