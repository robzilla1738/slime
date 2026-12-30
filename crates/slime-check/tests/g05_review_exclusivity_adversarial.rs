//! Independent blind adversarial tests for G05 (`slime_check::gpu_exclusivity`).

use std::collections::HashMap;

use slime_check::{check_gpu_dispatches, check_module, TypeCtx};
use slime_diagnostics::{DiagnosticBag, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

fn check_src(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    checked
        .diagnostics
        .as_slice()
        .iter()
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

fn check_hir_gpu(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse errors: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let tctx = TypeCtx::new();
    let mut diags = DiagnosticBag::new();
    let _ = check_gpu_dispatches(&hir, &HashMap::new(), &tctx, &mut diags);
    diags
        .as_slice()
        .iter()
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

#[test]
fn control_alias_uniform_alignment_and_branch_isolation() {
    let alias_src = r#"
@gpu(compute) @workgroup_size(64)
fn k(@builtin(global_invocation_id) gid: vec3u, @uniform u: f32, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = src[gid.x] + u
}

fn bad(u: f32, buf: gpu_buf<f32>) uses { Gpu } {
    let alias = buf
    Gpu.dispatch(k, [1u32, 1u32, 1u32], u, buf, alias)
}
"#;
    let codes = check_hir_gpu(alias_src);
    assert!(
        codes.iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "expected E_GPU_BINDING_ALIAS, got {codes:?}"
    );

    let branch_src = r#"
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn branches(cond: bool, mut buf: gpu_buf<f32>) uses { Gpu } {
    if cond {
        Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    } else {
        buf[0] = 2.0f32
    }
}
"#;
    let branch_codes = check_hir_gpu(branch_src);
    assert!(
        !branch_codes.iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "then-branch hazard bled into else-branch: {branch_codes:?}"
    );
}

#[test]
fn control_real_check_module_rejects_alias() {
    let src = r#"
@gpu(compute) @workgroup_size(64)
fn copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i]
}

fn bad(buf: gpu_buf<f32>) uses { Gpu } {
    let b2 = buf
    Gpu.dispatch(copy_buf, [1u32, 1u32, 1u32], buf, b2)
}
"#;
    let codes = check_src(src);
    assert!(
        codes.iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "check_module missed alias: {codes:?}"
    );
}

#[test]
fn adversarial_chained_slice_composes_offsets() {
    // buf.slice(64, 64).slice(0, 64) covers [64..128], which aliases buf.slice(64, 64).
    let src = r#"
@gpu(compute) @workgroup_size(64)
fn k(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = src[gid.x]
}

fn bad(buf: gpu_buf<f32>) uses { Gpu } {
    let s = buf.slice(64, 64)
    Gpu.dispatch(k, [1u32, 1u32, 1u32], s.slice(0, 64), buf.slice(64, 64))
}
"#;
    let codes = check_hir_gpu(src);
    assert!(
        codes.iter().any(|c| c == "E_GPU_BINDING_ALIAS"),
        "chained slice offset failed to compose; missed alias: {codes:?}"
    );
}

#[test]
fn adversarial_gpu_cap_method_args_are_checked() {
    // Passing a mutating expression or aliased dispatch inside Gpu.submit(...) args must be checked.
    let src = r#"
@gpu(compute) @workgroup_size(64)
fn k(@builtin(global_invocation_id) gid: vec3u, @storage(read) src: gpu_buf<f32>, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = src[gid.x]
}

fn bad(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(k, [1u32, 1u32, 1u32], buf, buf)
    Gpu.submit({
        buf[0] = 1.0f32
        Gpu.dispatch(k, [1u32, 1u32, 1u32], buf, buf)
    })
}
"#;
    let src2 = r#"
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn bad_submit_arg(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    Gpu.submit({
        buf[0] = 1.0f32
        buf
    })
}
"#;
    let _ = check_hir_gpu(src);
    let codes = check_hir_gpu(src2);
    assert!(
        codes.iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "Gpu.submit skipped checking its argument expression: {codes:?}"
    );
}

#[test]
fn adversarial_gpu_cancel_keeps_in_flight_until_wait() {
    let src = r#"
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn bad_cancel_write(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    Gpu.submit()
    Gpu.cancel(buf)
    buf[0] = 2.0f32
}
"#;
    let codes = check_hir_gpu(src);
    assert!(
        codes.iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "Gpu.cancel cleared in-flight rights immediately without fence retirement: {codes:?}"
    );
}

#[test]
fn adversarial_partial_wait_and_unmap_do_not_unlock_whole_buffer() {
    let wait_src = r#"
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn bad_partial_wait(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    Gpu.submit()
    Gpu.wait(buf.slice(0, 1))
    buf[500] = 2.0f32
}
"#;
    let wait_codes = check_hir_gpu(wait_src);
    assert!(
        wait_codes.iter().any(|c| c == "E_GPU_IN_FLIGHT"),
        "waiting on 1-byte slice unlocked the entire buffer: {wait_codes:?}"
    );

    let unmap_src = r#"
fn bad_partial_unmap(mut buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.map_write(buf)
    Gpu.unmap(buf.slice(0, 1))
    buf[500] = 2.0f32
}
"#;
    let unmap_codes = check_hir_gpu(unmap_src);
    assert!(
        unmap_codes.iter().any(|c| c == "E_GPU_HOST_MAP"),
        "unmapping 1-byte slice cleared active write map over whole buffer: {unmap_codes:?}"
    );
}

#[test]
fn adversarial_device_lost_and_release_checked_on_map_and_index_read() {
    let map_src = r#"
fn bad_map_lost(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.device_lost()
    Gpu.map_write(buf)
}
"#;
    let map_codes = check_hir_gpu(map_src);
    assert!(
        map_codes.iter().any(|c| c == "E_GPU_DEVICE_LOST"),
        "Gpu.map_write ignored device_lost: {map_codes:?}"
    );

    let read_rel_src = r#"
fn bad_read_released(buf: gpu_buf<f32>) -> f32 uses { Gpu } {
    Gpu.release(buf)
    buf[0]
}
"#;
    let read_rel_codes = check_hir_gpu(read_rel_src);
    assert!(
        read_rel_codes.iter().any(|c| c == "E_GPU_STALE_HANDLE"),
        "index read ignored released buffer handle: {read_rel_codes:?}"
    );

    let read_lost_src = r#"
fn bad_read_lost(buf: gpu_buf<f32>) -> f32 uses { Gpu } {
    Gpu.device_lost()
    buf[0]
}
"#;
    let read_lost_codes = check_hir_gpu(read_lost_src);
    assert!(
        read_lost_codes.iter().any(|c| c == "E_GPU_DEVICE_LOST"),
        "index read ignored device_lost: {read_lost_codes:?}"
    );
}

#[test]
fn adversarial_double_unmap_rejected() {
    let src = r#"
fn bad_double_unmap(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.map_write(buf)
    Gpu.unmap(buf)
    Gpu.unmap(buf)
}
"#;
    let codes = check_hir_gpu(src);
    assert!(
        codes.iter().any(|c| c == "E_GPU_STALE_HANDLE"),
        "double Gpu.unmap was silently accepted: {codes:?}"
    );
}

#[test]
fn adversarial_new_dispatch_after_cancel_and_wait_allows_readback() {
    let src = r#"
@gpu(compute) @workgroup_size(64)
fn kw(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) dst: gpu_buf<f32>) {
    dst[gid.x] = 1.0f32
}

fn recover_after_cancel(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    Gpu.submit()
    Gpu.cancel(buf)
    Gpu.wait(buf)
    Gpu.dispatch(kw, [1u32, 1u32, 1u32], buf)
    Gpu.submit()
    Gpu.wait(buf)
    Gpu.readback(buf)
}
"#;
    let codes = check_hir_gpu(src);
    assert!(
        !codes.iter().any(|c| c == "E_GPU_ABANDONED_GENERATION"),
        "buffer remained permanently poisoned after cancel+wait+new dispatch+wait: {codes:?}"
    );
}
