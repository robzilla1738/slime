//! Independent adversarial tests for `helium-w03-forks` (`5e723a7d`):
//! owned fork outputs, `Ref`/`ColumnsView` isolation, `forks(s, 0)`,
//! and `try_emit_fork_gpu_kernel` cleanup & GPU parity.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use slime_check::PointerWidth;

#[test]
fn owned_fork_outputs_zero_count_and_mixed_default_fields() {
    let src = r#"
@copy
struct Seed { base: u64 }
struct OwnedOut {
    tag: u8,
    items: Vec<u64>,
    name: String,
    opt: Option<u64>,
}
pub fn run_zero_and_owned() -> i32 {
    let s = Seed { base: 5u64 }
    let empty: Vec<OwnedOut> = forks(s, 0u64) |mut w, i| {
        OwnedOut {
            tag: i.to_u8(),
            items: Vec.<u64>.new(),
            name: String.from("never"),
            opt: None,
        }
    }
    if empty.len() != 0usize { return 1i32 }

    let out = forks(s, 6u64) |mut w, i| {
        let mut xs = Vec.<u64>.new()
        xs.push(w.base + i)
        xs.push(i * 2u64)
        OwnedOut {
            tag: i.to_u8(),
            items: xs,
            name: String.from("ok"),
            opt: Some(i),
        }
    }
    if out.len() != 6usize { return 2i32 }
    for j in 0usize..6usize {
        if out[j].tag != j.to_u8() { return 3i32 }
        if out[j].items.len() != 2usize || out[j].items[0usize] != 5u64 + j.to_u64() { return 4i32 }
        if out[j].items[1usize] != j.to_u64() * 2u64 { return 5i32 }
        if out[j].name.as_str() != "ok" { return 6i32 }
        if out[j].opt != Some(j.to_u64()) { return 7i32 }
    }
    42i32
}
"#;
    support::run_4_backends_i32(
        "helium_w03_owned_zero",
        src,
        &[("run_zero_and_owned", 42)],
        true,
    );
}

#[test]
fn owned_fork_outputs_reject_views_handles_and_linear_structs() {
    let view_struct = r#"
struct BadView { label: str }
pub fn bad() -> i32 {
    let msg = String.from("hi")
    let _out = forks(0u64, 2u64) |mut _w, _i| {
        BadView { label: msg.as_str() }
    }
    0i32
}
"#;
    let linear_struct = r#"
@linear
struct Token { id: u64 }
pub fn bad() -> i32 {
    let _out = forks(0u64, 2u64) |mut _w, i| {
        Token { id: i }
    }
    0i32
}
"#;
    let ref_mut_capture = r#"
@copy
struct Cfg { scale: u64 }
pub fn bad() -> i32 {
    let mut cfg = Cfg { scale: 3u64 }
    let r = &mut cfg
    let _out = forks(1u64, 2u64) |mut w, i| {
        r.scale = i
        w + i
    }
    0i32
}
"#;
    let mut_cols_capture = r#"
@copy
struct Row { x: u64, y: u64 }
pub fn bad() -> i32 {
    let mut tbl = columns<Row>.new()
    tbl.push(Row { x: 1u64, y: 2u64 })
    let mut view = tbl.project(x)
    let _out = forks(0u64, 1u64) |mut _w, _i| {
        view.x[0usize] = 9u64
        1u64
    }
    0i32
}
"#;
    for (name, src) in [
        ("view_struct", view_struct),
        ("linear_struct", linear_struct),
        ("ref_mut_capture", ref_mut_capture),
        ("mut_cols_capture", mut_cols_capture),
    ] {
        let diags = support::check_diags(src, slime_check::Edition::V05, None, false);
        assert!(
            diags.iter().any(|d| d.severity == slime_diagnostics::Severity::Error),
            "{name} MUST be rejected by check/lower, got diags: {diags:?}"
        );
    }
}

#[test]
fn fork_gpu_candidate_leaves_no_orphaned_functions_when_body_is_ineligible() {
    let src = r#"
@copy
struct W { x: u64 }
fn host_side(v: u64) -> u64 {
    let mut tmp = Vec.<u64>.new()
    tmp.push(v)
    tmp[0usize]
}
pub fn run_all() -> i32 {
    let w = W { x: 10u64 }
    let alloc_out = forks(w, 4u64) |mut s, i| {
        let mut v = Vec.<u64>.new()
        v.push(s.x + i)
        v[0usize]
    }
    let nested_out = forks(w, 2u64) |mut s, i| {
        let inner = forks(s, 2u64) |mut t, j| { t.x + i + j }
        inner[0usize] + inner[1usize]
    }
    let closure_out = forks(w, 4u64) |mut s, i| {
        let bump = |a: u64| a + 1u64
        bump(s.x + i)
    }
    let helper_out = forks(w, 4u64) |mut s, i| {
        host_side(s.x + i)
    }
    let pure_out = forks(w, 4u64) |mut s, i| {
        (s.x + i) * 3u64
    }
    if alloc_out[3usize] != 13u64 { return 1i32 }
    if nested_out[1usize] != 23u64 { return 2i32 }
    if closure_out[3usize] != 14u64 { return 3i32 }
    if helper_out[3usize] != 13u64 { return 4i32 }
    if pure_out[3usize] != 39u64 { return 5i32 }
    42i32
}
"#;
    let mir = support::compile_mir_opts(
        "helium_w03_gpu_cleanup",
        src,
        PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    let gpu_fns: Vec<&str> = mir
        .functions
        .iter()
        .filter(|f| f.name.starts_with("__fork_gpu_"))
        .map(|f| f.name.as_str())
        .collect();
    // Only the pure inner fork of `nested_out` and `pure_out` should retain `__fork_gpu_*` kernels.
    assert_eq!(
        gpu_fns.len(),
        2,
        "expected exactly 2 retained __fork_gpu_* kernels (nested inner + pure_out), got {gpu_fns:?}"
    );
    // Check no orphaned helper/closure functions created during aborted GPU lowering remain.
    let mut all_names: Vec<&str> = mir.functions.iter().map(|f| f.name.as_str()).collect();
    all_names.sort();
    let closure_like: Vec<&str> = all_names
        .iter()
        .copied()
        .filter(|n| n.contains("closure"))
        .collect();
    assert!(
        closure_like.len() <= 6,
        "unexpected duplicate/orphaned closures from aborted __fork_gpu_* lowering: {closure_like:?}"
    );
    support::run_4_backends_i32("helium_w03_gpu_cleanup", src, &[("run_all", 42)], true);
}

#[test]
fn fork_gpu_candidate_does_not_duplicate_closures_on_abort() {
    // Baseline: exact same module without `forks` shouldn't have stray extra closures.
    // Specifically verify that a closure inside a `forks` body does NOT leave an extra
    // unreferenced closure function behind when `try_emit_fork_gpu_kernel` aborts!
    let src = r#"
@copy
struct W { x: u64 }
pub fn run_closure() -> i32 {
    let w = W { x: 2u64 }
    let out = forks(w, 3u64) |mut s, i| {
        let f = |z: u64| z + s.x + i
        f(1u64)
    }
    out[2usize].to_i32()
}
"#;
    let mir = support::compile_mir_opts(
        "helium_w03_closure_leak",
        src,
        PointerWidth::W64,
        slime_check::Edition::V05,
        None,
        false,
    );
    // Expect 1 `run_closure` + 1 outer fork worker closure + 1 inner `f` closure = no extra dup!
    let synth_closures: Vec<&str> = mir
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .filter(|n| n.starts_with("__closure_") || n.contains("_closure"))
        .collect();
    let gpu_fns: Vec<&str> = mir
        .functions
        .iter()
        .map(|f| f.name.as_str())
        .filter(|n| n.starts_with("__fork_gpu_"))
        .collect();
    assert!(gpu_fns.is_empty(), "closure fork should not retain gpu fn: {gpu_fns:?}");
    // Count how many inner closure functions exist with body `z + s.x + i`
    // (excluding the outer `forks()` env helpers `__t12_env_*`).
    let inner_dups = mir
        .functions
        .iter()
        .filter(|f| {
            f.param_count == 1
                && f.name != "run_closure"
                && !f.name.contains("par")
                && !f.name.starts_with("__t12_env_")
        })
        .count();
    assert_eq!(
        inner_dups,
        1,
        "expected exactly 1 inner closure function (count={inner_dups}, closures={synth_closures:?}, all={:?})",
        mir.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
}
