//! Columnar speculative snapshot forking (`W03`: *Try ten thousand futures at once*).
//!
//! Packs copies of a pure snapshot as columns so they run across scalar CPU,
//! grouped 4-wide SIMD-friendly CPU lanes, multi-core CPU, or a physical GPU
//! via `slime_gpu::NativeGpuDriver`, while allowing any copy to be pulled out
//! and replayed alone.

pub mod columns;
pub mod domains;
pub mod effect_guard;
pub mod gpu;
pub mod grouping;
pub mod physics;

pub use columns::{MatchColumns, RetryColumns, ShopColumns};
pub use domains::{
    build_match_forks, build_retry_forks, build_shop_forks, run_domain_parallel, select_best_fork,
    step_match_world, step_retry_world, step_shop_world, verify_domain_pullout, MatchWorld,
    RetryWorld, ShopWorld,
};
pub use effect_guard::{ensure_pure_fork, EffectViolation, HostEffect};
pub use gpu::{
    dispatch_compiled_fork_metal, find_chrome_executable, run_physics_metal_gpu,
    run_physics_metal_gpu_with_math_mode, run_physics_vulkan_gpu, run_physics_webgpu_chrome,
    CompiledGpuForkRun, GpuForkRun, MetalMathMode, PHYSICS_MSL_FMA_MUTANT,
    PHYSICS_MSL_NATIVE_F32_SOURCE, PHYSICS_MSL_SOURCE, PHYSICS_WGSL_FMA_MUTANT,
    PHYSICS_WGSL_SOURCE,
};
pub use grouping::ForkPermutation;
pub use physics::{
    build_base_physics_world, build_physics_forks, hash_physics_batch, run_physics_packed_cpu,
    run_physics_parallel_cpu, run_physics_scalar, step_physics_world_fma_mutant,
    step_physics_world_scalar, verify_physics_pullout, Body2D, PackedStats, PhysicsColumns,
    PhysicsWorld, XorShift64, BODIES_PER_WORLD, DEFAULT_PHYSICS_TICKS, PHYSICS_WORDS_PER_WORLD,
};
