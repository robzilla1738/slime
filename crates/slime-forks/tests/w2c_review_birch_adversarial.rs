//! Blind adversarial tests for Wave 2C W03 WebGPU & Vulkan runners
//! (PR #567, reviewer helium-birch). Written before reading `w2c_webgpu_vulkan.rs`.

use std::path::Path;

use slime_forks::{
    build_physics_forks, hash_physics_batch, run_physics_metal_gpu, run_physics_scalar,
    run_physics_vulkan_gpu, run_physics_webgpu_chrome, PHYSICS_MSL_SOURCE,
    PHYSICS_WGSL_FMA_MUTANT, PHYSICS_WGSL_SOURCE,
};
use slime_gpu::GpuErrorKind;

#[test]
fn vulkan_rejects_empty_short_unaligned_and_bad_magic_spirv() {
    let dummy_bin = Path::new("/nonexistent/slime_gpu_vulkan");
    let cases: &[(&str, &[u8])] = &[
        ("empty", &[]),
        ("short_16b", &[0x03, 0x02, 0x23, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        (
            "unaligned_21b",
            &[
                0x03, 0x02, 0x23, 0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            "bad_magic_20b",
            &[
                0xef, 0xbe, 0xad, 0xde, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
    ];
    for (label, bytes) in cases {
        let err = run_physics_vulkan_gpu(dummy_bin, &[], 1, "main", bytes)
            .expect_err(&format!("{label} SPIR-V must fail closed"));
        assert_eq!(
            err.kind,
            GpuErrorKind::ShaderInvalid,
            "expected ShaderInvalid for {label}, got {:?}",
            err.kind
        );
    }
}

#[test]
fn webgpu_rejects_invalid_wgsl_on_empty_and_nonempty_batches() {
    let bad_wgsl = "@compute @workgroup_size(1) fn broken() { let x: u32 = ; }";
    let err_empty = run_physics_webgpu_chrome(&[], 1, "broken", bad_wgsl)
        .expect_err("invalid WGSL must fail even on 0-world batch");
    assert_eq!(
        err_empty.kind,
        GpuErrorKind::ShaderInvalid,
        "expected ShaderInvalid on empty batch, got {err_empty:?}"
    );

    let worlds = build_physics_forks(4, true);
    let err_nonempty = run_physics_webgpu_chrome(&worlds, 4, "broken", bad_wgsl)
        .expect_err("invalid WGSL must fail on non-empty batch");
    assert_eq!(
        err_nonempty.kind,
        GpuErrorKind::ShaderInvalid,
        "expected ShaderInvalid on non-empty batch, got {err_nonempty:?}"
    );
}

#[test]
fn webgpu_matches_cpu_and_metal_bit_exactly_and_mutant_diverges() {
    let worlds = build_physics_forks(16, true);
    let ticks = 120;
    let cpu = run_physics_scalar(&worlds, ticks);
    let cpu_hash = hash_physics_batch(&cpu);

    let wgpu = run_physics_webgpu_chrome(&worlds, ticks, "slime_forks_physics", PHYSICS_WGSL_SOURCE)
        .expect("live Chrome WebGPU exact shader must succeed");
    assert_eq!(hash_physics_batch(&wgpu.worlds), cpu_hash, "WebGPU must match CPU bit-for-bit");

    let mut_run =
        run_physics_webgpu_chrome(&worlds, ticks, "slime_forks_physics_mutant", PHYSICS_WGSL_FMA_MUTANT)
            .expect("WGSL FMA mutant must compile and run");
    assert_ne!(
        hash_physics_batch(&mut_run.worlds),
        cpu_hash,
        "WGSL FMA mutant should diverge from exact IEEE-754 RN CPU"
    );

    if let Ok(metal_bin) = std::env::var("SLIME_GPU_METAL") {
        let metal_path = Path::new(&metal_bin);
        if metal_path.exists() {
            let metal =
                run_physics_metal_gpu(metal_path, &worlds, ticks, "slime_forks_physics", PHYSICS_MSL_SOURCE)
                    .expect("live Metal exact shader must succeed");
            assert_eq!(
                hash_physics_batch(&metal.worlds),
                cpu_hash,
                "Metal must match CPU and WebGPU bit-for-bit"
            );
        }
    }
}
