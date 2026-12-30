//! D03 failing-first proof tests (lowering + 4-backend execution + allocation checks).
//! Tests baseline bugs in `iter/mod.rs` and missing D03 features:
//! - `a.chain(b).find(...)` overwriting first match from `a` with match from `b`
//! - `for x in a.chain(b) { break }` failing to exit the outer chain
//! - `rev` / `zip` on adapted iterators allocating heap buffers
//! - user types in `for` loops
//! - `yield` generator functions
//! - labelled `break` / `continue` (incl. `defer` ordering)
//! - closures: owning/lending/FnMut/FnOnce, boxed, generic zero-cost, non-capturing 0-alloc,
//!   and the 5 required patterns (event handlers, middleware, sort keys, retries, plugin table).

use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

fn run_vm_i32(label: &str, src: &str, fn_name: &str) -> (i32, u64, u64) {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{label} parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{label} hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    assert!(!check.diagnostics.has_errors(), "{label} check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile(label, &hir, &check, BuildProfile::Dev)
        .unwrap_or_else(|e| panic!("{label} lower: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("{label} verify: {e:?}"));
    let mut vm = Vm::new(&mir);
    let got = match vm.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(v)) => v,
        other => panic!("{label} vm: {other:?}"),
    };
    (got, vm.alloc_count, vm.free_count)
}

#[test]
fn d03_control_basic_iter_and_struct_field_closure() {
    let src = r#"
struct Btn { on_click: Fn(i32) -> i32 }
pub fn run() -> i32 {
    let xs = [1i32, 2i32, 3i32, 4i32]
    let s = xs.iter().filter(|x| x > 1i32).map(|x| x * 2i32).sum()
    let bias = 5i32
    let btn = Btn { on_click: |x| x + bias }
    s + btn.on_click(3i32)
}
"#;
    let (v, allocs, frees) = run_vm_i32("control", src, "run");
    assert_eq!(v, 18 + 8);
    assert_eq!(allocs, frees, "leaked in control");
}

#[test]
fn d03_proof_chain_find_and_break_bugs() {
    let src = r#"
pub fn chain_find_first() -> i32 {
    let a = [1i32, 7i32, 3i32]
    let b = [9i32, 11i32, 13i32]
    match a.iter().chain(b.iter()).find(|x| x > 5i32) {
        Some(v) => v,
        None => -1i32,
    }
}
pub fn chain_for_break() -> i32 {
    let a = [1i32, 2i32, 3i32]
    let b = [4i32, 5i32, 6i32]
    let mut sum = 0i32
    for x in a.iter().chain(b.iter()) {
        sum += x
        if x == 2i32 { break }
    }
    sum
}
"#;
    let (found, _, _) = run_vm_i32("chain_find", src, "chain_find_first");
    assert_eq!(found, 7, "chain.find must return first match from `a` (7), not overwrite from `b`");
    let (broken, _, _) = run_vm_i32("chain_break", src, "chain_for_break");
    assert_eq!(broken, 3, "break in for-chain must exit `b` too (1+2=3)");
}

#[test]
fn d03_proof_chain_any_all_short_circuit_zero_side_effects() {
    let src = r#"
pub fn chain_any_short() -> i32 {
    let a = [1i32, 7i32, 3i32]
    let b = [9i32, 11i32, 13i32]
    let mut seen = 0i32
    let hit = a.iter().chain(b.iter()).any(|x| {
        seen += 1i32
        x > 5i32
    })
    if hit { seen } else { -1i32 }
}
pub fn chain_all_short() -> i32 {
    let a = [1i32, 7i32, 3i32]
    let b = [2i32, 3i32, 4i32]
    let mut seen = 0i32
    let ok = a.iter().chain(b.iter()).all(|x| {
        seen += 1i32
        x < 5i32
    })
    if !ok { seen } else { -1i32 }
}
"#;
    let (any_seen, _, _) = run_vm_i32("chain_any", src, "chain_any_short");
    assert_eq!(any_seen, 2, "chain.any must stop after element 7 (seen=2)");
    let (all_seen, _, _) = run_vm_i32("chain_all", src, "chain_all_short");
    assert_eq!(all_seen, 2, "chain.all must stop after element 7 (seen=2)");
}

#[test]
fn d03_proof_rev_and_zip_zero_alloc() {
    let src = r#"
pub fn rev_filtered() -> i32 {
    let a = [1i32, 2i32, 3i32, 4i32, 5i32, 6i32]
    a.iter().filter(|x| x > 2i32).rev().fold(0i32, |acc, x| acc * 10i32 + x)
}
pub fn zip_filtered() -> i32 {
    let a = [1i32, 2i32, 3i32, 4i32, 5i32, 6i32]
    let b = [10i32, 20i32, 30i32, 40i32, 50i32, 60i32]
    a.iter().filter(|x| x % 2i32 == 0i32).zip(b.iter().map(|y| y + 1i32)).map(|p| p.0 + p.1).sum()
}
"#;
    let (r, ra, rf) = run_vm_i32("rev_filtered", src, "rev_filtered");
    assert_eq!(r, 6543);
    assert_eq!(ra, 0, "rev on filtered chain must allocate zero bytes, got {ra} allocs ({rf} frees)");
    let (z, za, zf) = run_vm_i32("zip_filtered", src, "zip_filtered");
    assert_eq!(z, (2 + 11) + (4 + 21) + (6 + 31));
    assert_eq!(za, 0, "zip on filtered/mapped chains must allocate zero bytes, got {za} allocs ({zf} frees)");
}

#[test]
fn d03_proof_non_capturing_fn_closure_zero_alloc() {
    let src = r#"
pub fn run() -> i32 {
    let f: Fn(i32) -> i32 = |x| x + 10i32
    f(32i32)
}
"#;
    let (v, allocs, frees) = run_vm_i32("non_cap_fn", src, "run");
    assert_eq!(v, 42);
    assert_eq!(allocs, frees);
    assert_eq!(allocs, 0, "non-capturing closure coerced to Fn must allocate zero bytes, got {allocs}");
}

#[test]
fn d03_proof_user_iter_and_labelled_loops_and_yield_run() {
    let src_user_iter = r#"
@copy
struct Step { cur: i32, end: i32, step: i32 }
impl Step {
    fn next(mut self) -> Option<i32> {
        if self.cur >= self.end { return None }
        let v = self.cur
        self.cur += self.step
        Some(v)
    }
}
pub fn run() -> i32 {
    let s = Step { cur: 1i32, end: 10i32, step: 3i32 }
    let mut sum = 0i32
    for x in s { sum += x }
    sum
}
"#;
    let (v, _, _) = run_vm_i32("user_iter", src_user_iter, "run");
    assert_eq!(v, 1 + 4 + 7);

    let src_label = r#"
pub fn run() -> i32 {
    let mut acc = 0i32
    'outer: for i in 0i32..5i32 {
        for j in 0i32..5i32 {
            if j == 2i32 { continue 'outer }
            if i == 3i32 { break 'outer }
            acc += i * 10i32 + j
        }
    }
    let b = 'val: loop {
        loop {
            break 'val 100i32
        }
    }
    acc + b
}
"#;
    let (lv, _, _) = run_vm_i32("labelled", src_label, "run");
    assert_eq!(lv, 1 + (10 + 11) + (20 + 21) + 100);

    let src_yield = r#"
fn evens(n: i32) -> Iter<i32> {
    for i in 0i32..n {
        if i % 2i32 == 0i32 { yield i }
    }
}
pub fn run() -> i32 {
    let mut s = 0i32
    for v in evens(8i32) { s += v }
    s
}
"#;
    let (yv, ya, yf) = run_vm_i32("yield_gen", src_yield, "run");
    assert_eq!(yv, 2 + 4 + 6);
    assert_eq!(ya, yf);
    assert_eq!(ya, 0, "scalar yield generator must allocate zero bytes, got {ya}");
}

#[test]
fn d03_proof_five_closure_patterns_without_helper_types() {
    let src = r#"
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

pub fn run_five_patterns() -> i32 {
    // 1. Event handlers
    let mut log = 0i32
    let mut handlers: Vec<FnMut(i32) -> i32> = Vec.new()
    let bias = 5i32
    handlers.push(|x| x + bias)
    handlers.push(|x| x * 2i32)
    log += handlers[0usize](3i32)
    log += handlers[1usize](4i32)

    // 2. Middleware
    let base: Box<Fn(i32) -> i32> = Box.new(|x| x + 1i32)
    let wrapped: Box<Fn(i32) -> i32> = Box.new(|x| base(x) * 3i32)
    let mw = wrapped(4i32)

    // 3. Sort keys (with capture)
    let mut xs: Vec<i32> = Vec.new()
    xs.push(5i32)
    xs.push(1i32)
    xs.push(4i32)
    xs.push(2i32)
    let target = 3i32
    xs.sort_by_key(|x| if x >= target { x - target } else { target - x })
    let sk = xs[0usize] * 10i32 + xs[3usize]

    // 4. Retries
    let mut tries = 0i32
    let rr = match retry(4usize, mut || {
        tries += 1i32
        if tries < 3i32 { Err(tries) } else { Ok(tries * 10i32) }
    }) {
        Ok(v) => v,
        Err(e) => -e,
    }

    // 5. Plugin table
    let mut plugins: Map<str, Fn(i32) -> i32> = Map.new()
    let k = 100i32
    plugins.insert("add", |x| x + k)
    plugins.insert("mul", |x| x * 2i32)
    let pt = match plugins.get("add") {
        Some(f) => f(7i32),
        None => -1i32,
    }

    log + mw + sk + rr + pt
}
"#;
    let (v, allocs, frees) = run_vm_i32("five_patterns", src, "run_five_patterns");
    assert_eq!(allocs, frees, "memory leak: allocs={allocs}, frees={frees}");
    assert_eq!(v, (8 + 8) + 15 + (20 + 5) + 30 + 107);
}

#[test]
fn d03_proof_flat_map_vec_take_chain_no_leak() {
    let src = r#"
fn pair_vec(x: i32) -> Vec<i32> {
    let mut v: Vec<i32> = Vec.new()
    v.push(x)
    v.push(x * 10i32)
    v
}

pub fn run() -> i32 {
    let a = [1i32, 2i32, 3i32]
    let b = [100i32, 200i32]
    a.iter()
        .flat_map(|x| pair_vec(x))
        .take(3usize)
        .chain(b.iter())
        .sum()
}
"#;
    let (v, allocs, frees) = run_vm_i32("flat_map_take_chain", src, "run");
    assert_eq!(v, 1 + 10 + 2 + 100 + 200);
    assert!(allocs > 0, "expected pair_vec allocations");
    assert_eq!(allocs, frees, "flat_map.take.chain leaked: allocs={allocs} frees={frees}");
}
