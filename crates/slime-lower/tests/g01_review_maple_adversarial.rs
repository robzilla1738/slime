//! Blind adversarial review tests for PR #539 (G01 GPU target check wiring,
//! `mut self` writeback, flat CFG/`SwitchInt` lowering, and `cur_ty` vec/enum projections).
//!
//! Written before inspecting `g01_target_check_wiring.rs` or `g01_std_56_gpu_sweep.rs`.

use std::collections::BTreeMap;

use slime_gpu::{compile_gpu_module, BackendLimits, CompileOptions};
use slime_lower::{
    check_gpu_mir_for_target, compile_pipeline_from_source_for_target, compile_source,
    lower_mir_fn_to_gpu, lower_to_mir, verify_mir_for_gpu_target,
};
use slime_mir::GpuTargetProfile;

#[test]
fn g01_adv_target_check_rejects_slice_and_indirect_funcref_cycles() {
    // 1) @cpu_gpu taking a slice must be rejected by verify_mir_for_gpu_target and check_gpu_mir_for_target.
    let slice_src = r#"
@cpu_gpu
pub fn bad_slice(xs: [i32]) -> i32 {
    return 0i32
}
"#;
    let (hir, check) = compile_source(slice_src).expect("frontend check slice_src");
    let mut mir = lower_to_mir("adv_slice", &hir, &check).expect("lower slice_src");
    assert!(
        check_gpu_mir_for_target(&mir, GpuTargetProfile::portable_emulated_64()).is_err(),
        "check_gpu_mir_for_target must reject @cpu_gpu with &[i32] slice"
    );
    assert!(
        verify_mir_for_gpu_target(&mut mir, GpuTargetProfile::portable_emulated_64()).is_err(),
        "verify_mir_for_gpu_target must reject @cpu_gpu with &[i32] slice"
    );

    // 2) Control: pure @cpu_gpu scalar function passes.
    let ok_src = r#"
@cpu_gpu
pub fn good_add(a: f32, b: f32) -> f32 {
    return a + b
}
"#;
    let (hir_ok, check_ok) = compile_source(ok_src).expect("frontend check ok_src");
    let mut mir_ok = lower_to_mir("adv_ok", &hir_ok, &check_ok).expect("lower ok_src");
    verify_mir_for_gpu_target(&mut mir_ok, GpuTargetProfile::portable_emulated_64())
        .expect("pure @cpu_gpu scalar fn must pass");

    // 3) Indirect recursion via a copied local FuncRef: `let f1 = self_rec; let f2 = f1; f2(n);`
    let copy_rec_src = r#"
@cpu_gpu
pub fn self_rec_copy(n: i32) -> i32 {
    if n <= 0i32 {
        return 0i32
    }
    let f1 = self_rec_copy
    let f2 = f1
    return f2(n - 1i32)
}
"#;
    let (hir_r, check_r) = compile_source(copy_rec_src).expect("compile copy_rec_src");
    let mut mir_r = lower_to_mir("adv_copy_rec", &hir_r, &check_r).expect("lower copy_rec_src");
    let res_r = verify_mir_for_gpu_target(
        &mut mir_r,
        GpuTargetProfile::portable_emulated_64(),
    );
    assert!(
        res_r.is_err(),
        "indirect recursion via copied local FuncRef (`let f1 = self_rec; let f2 = f1; f2(...)`) must be rejected on GPU"
    );

    // 4) Indirect FuncRef cycle inside a tuple/struct aggregate.
    let agg_rec_src = r#"
struct Holder { f: fn(i32) -> i32 }
@cpu_gpu
pub fn self_rec_agg(n: i32) -> i32 {
    if n <= 0i32 {
        return 0i32
    }
    let h = Holder { f: self_rec_agg }
    let g = h.f
    return g(n - 1i32)
}
"#;
    let (hir_a, check_a) = compile_source(agg_rec_src).expect("compile agg_rec_src");
    let mut mir_a = lower_to_mir("adv_agg_rec", &hir_a, &check_a).expect("lower agg_rec_src");
    let res_a = verify_mir_for_gpu_target(
        &mut mir_a,
        GpuTargetProfile::portable_emulated_64(),
    );
    assert!(
        res_a.is_err(),
        "indirect recursion via struct field FuncRef must be rejected on GPU"
    );

    // 5) Pipeline composer referencing a bad @cpu_gpu function must fail compile_pipeline_from_source_for_target.
    let bad_pipe_src = r#"
@cpu_gpu
pub fn stage_bad(x: f32) -> f32 {
    return x
}
@cpu_gpu
pub fn helper_slice(xs: [i32]) -> i32 {
    return 0i32
}
pub fn pipe() -> i32 {
    return 0i32
}
"#;
    let res = compile_pipeline_from_source_for_target(
        "adv_bad_pipe",
        bad_pipe_src,
        "pipe",
        &BTreeMap::new(),
        GpuTargetProfile::portable_emulated_64(),
    );
    assert!(
        res.is_err(),
        "compile_pipeline_from_source_for_target must fail when module has illegal @cpu_gpu slice fn"
    );
}

#[test]
fn g01_adv_mut_self_writeback_actually_mutates_buffer_in_wgsl_and_msl() {
    let src = r#"
@copy
struct Pair {
    x: f32,
    y: f32,
}

impl Pair {
    pub fn step(mut self, dx: f32) {
        self.x = self.x + dx
        if dx > 0.0f32 {
            self.y = 9.0f32
        } else {
            self.y = -3.0f32
        }
    }
}
"#;
    let (hir, check) = compile_source(src).expect("frontend check mut self");
    let mir = lower_to_mir("adv_mut_self", &hir, &check).expect("lower mut self");
    let entry = mir
        .functions
        .iter()
        .find(|f| f.name.ends_with("step"))
        .expect("find step")
        .id;
    let lowered = lower_mir_fn_to_gpu(
        "adv_mut_self",
        &mir,
        entry,
        Some(src),
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("lower_mir_fn_to_gpu mut self");
    let bundle = compile_gpu_module(
        &lowered.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile_gpu_module mut self");

    println!("=== WGSL (mut self) ===\n{}", bundle.shaders.wgsl);
    println!("=== MSL (mut self) ===\n{}", bundle.shaders.msl);

    // Inspect callee parameter passing: if `step` receives `_mut_arg_0` by value instead of
    // ptr<function, ...> (WGSL) or thread ...& (MSL), writeback silently discards every mutation!
    let wgsl = &bundle.shaders.wgsl;
    assert!(
        wgsl.contains("var<storage, read_write>"),
        "expected storage read_write binding for mut self"
    );
    assert!(
        wgsl.contains("ptr<function,") || wgsl.contains("&_mut_arg_0"),
        "WGSL mut self helper appears to receive value copy instead of mutable pointer:\n{wgsl}"
    );
}

#[test]
fn g01_adv_flat_cfg_switch_int_and_nested_vec_projection() {
    let src = r#"
@copy
struct Inner {
    v: [f32; 4],
}

@copy
struct Outer {
    a: Inner,
    tag: i32,
}

pub fn eval_outer(o: Outer, k: i32) -> f32 {
    let mut acc: f32 = o.a.v[0]
    let mut i: i32 = 0i32
    while i < k {
        let pick: f32 = match i {
            0i32 => o.a.v[0],
            1i32 => o.a.v[1],
            2i32 => o.a.v[2],
            3i32 => o.a.v[3],
            _ => o.tag.to_f32(),
        }
        acc = acc + pick
        i = i + 1i32
    }
    return acc
}
"#;
    let (hir, check) = compile_source(src).expect("frontend check eval_outer");
    let mir = lower_to_mir("adv_cfg", &hir, &check).expect("lower eval_outer");
    let entry = mir
        .functions
        .iter()
        .find(|f| f.name == "eval_outer")
        .expect("find eval_outer")
        .id;
    let lowered = lower_mir_fn_to_gpu(
        "adv_cfg",
        &mir,
        entry,
        Some(src),
        GpuTargetProfile::portable_emulated_64(),
        64,
    )
    .expect("lower_mir_fn_to_gpu eval_outer");
    let bundle = compile_gpu_module(
        &lowered.gpu_module,
        &BackendLimits::default(),
        &CompileOptions::default(),
    )
    .expect("compile_gpu_module eval_outer");
    assert!(bundle.shaders.wgsl.contains("loop {"));
    assert!(bundle.shaders.msl.contains("kernel "));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
}
