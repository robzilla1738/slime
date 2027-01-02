//! TDD suite for W03 complete in-tree gaps:
//! 1. Read-only non-view `Vec<T>`, `String`, and `columns<T>` captures in parallel `forks(...)`
//!    workers (both local owners and implicit-ref params) across VM, verified Cranelift JIT,
//!    LLVM native (ASan/UBSan), and Wasm32.
//! 2. Automatic runtime GPU dispatch inside VM, Cranelift JIT, and native LLVM when a
//!    `forks(...)` body qualifies for GPU execution, with deterministic CPU fallback when
//!    ineligible or unset and fail-closed error when `SLIME_FORKS_GPU=1`.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::{Edition, PointerWidth};
use slime_mir::MirIntrinsic;

fn par_write_maps(mir: &slime_mir::Module) -> usize {
    mir.functions
        .iter()
        .filter(|f| {
            matches!(
                &f.intrinsic,
                Some(MirIntrinsic::ParForReduce { disjoint_writes: Some(w), .. })
                    if w.write_fields.len() == 1
            )
        })
        .count()
}

#[test]
fn passing_control_view_captures_stay_parallel() {
    let src = r#"
pub fn ctrl() -> i32 {
    let arr = [3u64, 5u64, 7u64]
    let v = arr[..]
    let out = forks(1u64, 6u64) |mut w, i| {
        w += v[(i % 3u64).to_usize()]
    }
    (out[0usize] + out[5usize]).to_i32()
}
"#;
    let mir = support::compile_mir_opts("w03c_ctrl", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(par_write_maps(&mir), 1);
    support::run_4_backends_i32("w03c_ctrl", src, &[("ctrl", 12)], true);
}

#[test]
fn non_view_vec_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
fn helper(xs: Vec<u64>) -> i32 {
    let out = forks(10u64, 8u64) |mut w, i| {
        let idx = (i % xs.len().to_u64()).to_usize()
        let v = xs[idx]
        w += v + xs.len().to_u64()
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_vec_local() -> i32 {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(2u64)
    xs.push(4u64)
    xs.push(6u64)
    let out = forks(1u64, 6u64) |mut w, i| {
        let s = xs[..]
        if !xs.is_empty() {
            w += s[(i % xs.len().to_u64()).to_usize()] + xs[(i % 3u64).to_usize()]
        }
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_vec_param() -> i32 {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(1u64)
    xs.push(3u64)
    helper(xs)
}
"#;
    let mir = support::compile_mir_opts("w03c_vec", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local Vec and param Vec forks() to parallelize via read-only view borrowing"
    );
    // run_vec_local: i=0..6, 1 + 2*xs[i%3] -> (5 + 9 + 13) * 2 = 54.
    // run_vec_param: i=0..8, 10 + 2 + xs[i%2] -> 4*(13 + 15) = 112.
    support::run_4_backends_i32(
        "w03c_vec",
        src,
        &[("run_vec_local", 54), ("run_vec_param", 112)],
        true,
    );
}

#[test]
fn non_view_string_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
fn str_helper(tag: String) -> i32 {
    let out = forks(0u64, 4u64) |mut w, i| {
        let bonus = if tag.starts_with("sl") { 10u64 } else { 0u64 }
        w = tag.len().to_u64() + bonus + i
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_str_local() -> i32 {
    let mut s: String = String.new()
    s.push_str("abcde")
    let out = forks(1u64, 4u64) |mut w, i| {
        let b = s.as_str().bytes()
        w += s.len().to_u64() + b[(i % 5u64).to_usize()].to_u64()
    }
    let mut sum = 0u64
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_str_param() -> i32 {
    let mut s: String = String.new()
    s.push_str("slime")
    str_helper(s)
}
"#;
    let mir = support::compile_mir_opts("w03c_str", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local String and param String forks() to parallelize via read-only view borrowing"
    );
    // run_str_local: b = [97,98,99,100,101], i=0..4 -> 4*(1 + 5) + (97+98+99+100) = 24 + 394 = 418.
    // run_str_param: i=0..4 -> (5+10)*4 + (0+1+2+3) = 66.
    support::run_4_backends_i32(
        "w03c_str",
        src,
        &[("run_str_local", 418), ("run_str_param", 66)],
        true,
    );
}

#[test]
fn non_view_columns_capture_dispatches_parallel_across_4_backends() {
    let src = r#"
@copy
struct Row { a: u32, b: u32 }
fn cols_helper(cols: columns<Row>) -> i32 {
    let out = forks(0u32, 6u64) |mut w, i| {
        let idx = (i % cols.len().to_u64()).to_usize()
        let r = cols[idx]
        w = r.a + r.b
    }
    let mut sum = 0u32
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_cols_local() -> i32 {
    let mut cols = columns.<Row>.new()
    cols.push(Row { a: 2u32, b: 10u32 })
    cols.push(Row { a: 5u32, b: 20u32 })
    let out = forks(1u32, 4u64) |mut w, i| {
        let idx = (i % cols.len().to_u64()).to_usize()
        w += cols.a[idx] + cols.b[idx]
    }
    let mut sum = 0u32
    for v in out { sum += v }
    sum.to_i32()
}
pub fn run_cols_param() -> i32 {
    let mut cols = columns.<Row>.new()
    cols.push(Row { a: 3u32, b: 4u32 })
    cols.push(Row { a: 6u32, b: 8u32 })
    cols_helper(cols)
}
"#;
    let mir = support::compile_mir_opts("w03c_cols", src, PointerWidth::W64, Edition::V05, None, false);
    assert_eq!(
        par_write_maps(&mir),
        2,
        "expected both local columns<T> and param columns<T> forks() to parallelize via read-only view borrowing"
    );
    // run_cols_local: (1+12 + 1+25) * 2 = 78.
    // run_cols_param: (7 + 14) * 3 = 63.
    support::run_4_backends_i32(
        "w03c_cols",
        src,
        &[("run_cols_local", 78), ("run_cols_param", 63)],
        true,
    );
}

#[test]
fn non_view_capture_mutation_stays_rejected() {
    let bad_vec = r#"
pub fn bad() {
    let mut xs: Vec<u64> = Vec.new()
    xs.push(1u64)
    let _out = forks(0u64, 2u64) |mut w, i| {
        xs.push(i)
        w += i
    }
}
"#;
    let diags = support::check_diags(bad_vec, Edition::V05, None, false);
    let codes = support::diag_codes(&diags);
    assert!(
        codes.iter().any(|c| c == "E0421"),
        "expected E0421 on mutating Vec inside forks, got {codes:?}: {diags:?}"
    );
}
