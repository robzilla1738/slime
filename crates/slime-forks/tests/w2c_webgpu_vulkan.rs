//! Wave 2C W03 tests: portable WGSL/WebGPU (live headless Chrome) + Vulkan dispatch plumbing.
//! Verifies bit-exact IEEE-754 parity across scalar CPU, Metal GPU, and WebGPU/WGSL,
//! plus fail-closed negative controls (invalid WGSL, FMA mutant, bad SPIR-V, wrong backend).

use std::path::PathBuf;

use slime_forks::{
    build_physics_forks, find_chrome_executable, run_physics_metal_gpu, run_physics_scalar,
    run_physics_vulkan_gpu, run_physics_webgpu_chrome, verify_physics_pullout,
    DEFAULT_PHYSICS_TICKS, PHYSICS_MSL_SOURCE, PHYSICS_WGSL_FMA_MUTANT, PHYSICS_WGSL_SOURCE,
};
use slime_gpu::{GpuBackendKind, GpuErrorKind};

fn metal_runtime_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_GPU_METAL") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for cand in [
        "../../.slime-local/targets/review-spruce/rt-gpu/slime_gpu_metal",
        "../../.slime-local/targets/review-spruce/slime-rt-gpu/slime_gpu_metal",
        "../../.slime-local/targets/W03/rt-gpu/slime_gpu_metal",
    ] {
        let pb = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(cand);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

#[test]
fn vulkan_dispatch_rejects_bad_spirv_and_wrong_backend() {
    let small = build_physics_forks(4, false);
    let dummy = PathBuf::from("/nonexistent/slime_gpu_vulkan");

    // Empty / unaligned / wrong-magic SPIR-V must fail closed before spawning.
    assert!(run_physics_vulkan_gpu(&dummy, &small, 1, "slime_forks_physics", &[]).is_err());
    assert!(run_physics_vulkan_gpu(&dummy, &small, 1, "slime_forks_physics", &[0u8; 21]).is_err());
    assert!(run_physics_vulkan_gpu(&dummy, &small, 1, "slime_forks_physics", &[0u8; 24]).is_err());

    // Valid SPIR-V header against a Metal binary must fail closed on backend mismatch.
    if let Some(rt) = metal_runtime_path() {
        let mut hdr = vec![0u8; 20];
        hdr[0..4].copy_from_slice(&0x0723_0203u32.to_le_bytes());
        let err = run_physics_vulkan_gpu(&rt, &small, 1, "slime_forks_physics", &hdr)
            .expect_err("Metal binary must be rejected when Vulkan backend is requested");
        assert!(err.to_string().contains("Vulkan"), "unexpected error: {err}");
    }
}

#[test]
fn webgpu_wgsl_parity_with_cpu_and_metal_and_negative_controls() {
    if find_chrome_executable().is_none() {
        eprintln!("SKIP webgpu_wgsl_parity: Chrome not installed");
        return;
    }

    // 1. Invalid WGSL must fail closed with ShaderInvalid for both non-empty and empty batches.
    let small = build_physics_forks(4, false);
    let e1 = run_physics_webgpu_chrome(&small, 1, "bad", "fn broken( {")
        .expect_err("invalid WGSL must fail closed");
    assert_eq!(e1.kind, GpuErrorKind::ShaderInvalid, "unexpected err: {e1}");
    let e2 = run_physics_webgpu_chrome(&[], 1, "bad", "fn broken( {")
        .expect_err("invalid WGSL must fail closed on empty batch");
    assert_eq!(e2.kind, GpuErrorKind::ShaderInvalid, "unexpected err: {e2}");

    // 2. Subnormal & Inf/NaN collision edge cases match scalar CPU bit-for-bit on WebGPU.
    let mut sub = build_physics_forks(1, false)[0];
    sub.bodies[0].px = 1.25;
    sub.bodies[0].py = 0.0;
    sub.bodies[0].vx = 0.0;
    sub.bodies[0].vy = 0.0;
    sub.bodies[0].radius = 1.0;
    sub.bodies[0].inv_mass = f32::from_bits(0x0000_0001);
    sub.bodies[1].px = 2.0;
    sub.bodies[1].py = 0.0;
    sub.bodies[1].vx = 0.0;
    sub.bodies[1].vy = 0.0;
    sub.bodies[1].radius = 1.0;
    sub.bodies[1].inv_mass = 0.0;
    let mut inf_w = sub;
    inf_w.bodies[0].inv_mass = f32::INFINITY;
    let edge_in = vec![sub, inf_w];
    let edge_cpu = run_physics_scalar(&edge_in, 2);
    let edge_wgpu = run_physics_webgpu_chrome(
        &edge_in,
        2,
        "slime_forks_physics",
        PHYSICS_WGSL_SOURCE,
    )
    .expect("WebGPU edge run");
    assert_eq!(edge_wgpu.device.backend, GpuBackendKind::WebGpu);
    for (idx, (c, g)) in edge_cpu.iter().zip(edge_wgpu.worlds.iter()).enumerate() {
        let (mismatches, first) = c.diff_bits(g);
        assert_eq!(mismatches, 0, "WebGPU edge[{idx}] diverged: first={first:?}");
    }

    // 3. FMA mutant negative control MUST diverge from exact scalar CPU.
    let mut mut_cpu = small[0];
    let mut_ref = run_physics_scalar(&[mut_cpu], DEFAULT_PHYSICS_TICKS);
    let mut_wgpu = run_physics_webgpu_chrome(
        &[mut_cpu],
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics_mutant",
        PHYSICS_WGSL_FMA_MUTANT,
    )
    .expect("WebGPU FMA mutant run");
    mut_cpu = mut_ref[0];
    let (mut_mismatches, _) = mut_cpu.diff_bits(&mut_wgpu.worlds[0]);
    assert!(mut_mismatches > 0, "WGSL FMA mutant unexpectedly matched scalar");

    // 4. 1,000 worlds x 240 ticks: exact bit-for-bit parity across CPU, WebGPU, and Metal!
    let init = build_physics_forks(1000, true);
    let cpu_out = run_physics_scalar(&init, DEFAULT_PHYSICS_TICKS);
    let wgpu_out = run_physics_webgpu_chrome(
        &init,
        DEFAULT_PHYSICS_TICKS,
        "slime_forks_physics",
        PHYSICS_WGSL_SOURCE,
    )
    .expect("WebGPU 1000-world run");
    assert_eq!(
        verify_physics_pullout(&init, &wgpu_out.worlds, DEFAULT_PHYSICS_TICKS, 1000, 999),
        Ok(1000)
    );
    for (i, (c, g)) in cpu_out.iter().zip(wgpu_out.worlds.iter()).enumerate() {
        let (mismatches, first) = c.diff_bits(g);
        assert_eq!(mismatches, 0, "WebGPU world[{i}] diverged: first={first:?}");
    }
    if let Some(rt) = metal_runtime_path() {
        let metal_out = run_physics_metal_gpu(
            &rt,
            &init,
            DEFAULT_PHYSICS_TICKS,
            "slime_forks_physics",
            PHYSICS_MSL_SOURCE,
        )
        .expect("Metal 1000-world run");
        for (i, (m, g)) in metal_out.worlds.iter().zip(wgpu_out.worlds.iter()).enumerate() {
            let (mismatches, first) = m.diff_bits(g);
            assert_eq!(mismatches, 0, "Metal vs WebGPU world[{i}] diverged: first={first:?}");
        }
    }
    println!(
        "webgpu_ok vendor={} arch={} wall_ms={:.2} worlds=1000 ticks={}",
        wgpu_out.device.vendor,
        wgpu_out.device.architecture,
        wgpu_out.total_wall_ns as f64 / 1_000_000.0,
        DEFAULT_PHYSICS_TICKS
    );
}
