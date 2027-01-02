//! Slime unified CPU/GPU shader IR, `std140`/`std430` layout engine,
//! zero-copy SoA binding manifest generator, and Naga multi-backend emitter
//! targeting **WGSL**, **GLSL ES**, **SPIR-V**, **MSL**, and **HLSL**.

pub mod backend;
pub mod capabilities;
pub mod cost;
pub mod device_replay;
pub mod error;
pub mod exact;
pub mod exclusivity;
mod glsl_es;
pub use glsl_es::{GlslEsBinding, GlslEsEntry, GlslEsShader};
pub mod hash;
mod compute;
pub mod ir;
pub mod layout;
pub mod mps_gemm;
pub mod naga_emit;
pub mod native_rt;
pub mod ptx;
pub mod race_check;
pub mod ray_query;
pub mod reflection;
pub mod resources;
mod spirv;
pub use spirv::SpirvCombinedSampler;
pub mod uniformity;
pub mod validate;
pub mod wgsl_embeds;

pub use backend::{
    AsyncPollStatus, AsyncReadbackTicket, CompiledPipelineInfo, DispatchMode, GpuBackendDriver,
    GpuExecutionSession, GpuTransferStats, TimingSample,
};
pub use capabilities::{
    portable_fallback_for, ray_query_support, required_features_for_module, resolve_feature_plan,
    FeatureFallback, FeaturePlan, FeatureRequest, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuFeatureFlags, RayQuerySupport,
};
pub use cost::{
    analyze_gpu_cost, GpuBottleneckKind, GpuCostConfig, GpuCostReport, GpuPassCost,
};
pub use device_replay::{
    run_capture_and_restore_no_readback, slice_first_divergence, ulp_distance_f32,
    verify_device_replay, CaptureAndRestoreOutcome, CaptureOverhead, CaptureStageSpec,
    CertificationTarget, DeviceReplayRecord, DiagnosticCheckpoint, DispatchShape, DivergenceSlice,
    ExecutionPlan, FenceOutcome, FenceOutcomeRecord, LaneElemKind, PlanStage, PlannedBuffer,
    PrecisionMode, RecordedDispatchMode, RecordedInput, ReplayBackend, ReplayMode, ReplayPrecision,
    ReplayReport, ReplayVerdict, DEVICE_REPLAY_MAGIC, DEVICE_REPLAY_SCHEMA_VERSION,
};
pub use error::{GpuError, GpuErrorKind};
pub use exact::{
    build_startup_probe_module, run_live_startup_probe, validate_precision_flow,
    ChipExactnessProfile, ChipProofCertificate, ExactnessOp, FloatPrecision,
    GpuMathModeProvenance, LiveStartupProbeResult, OpStartupResult, OpStrategy,
    PrecisionAnnotations, ProofScope, SoftwareGpuModel, StartupTestReport,
};
pub use exclusivity::{
    validate_entry_access, DirtyMask, GpuAccessMode, GpuBindingExclusivity, GpuDispatchPlan,
    GpuDispatchSpec, GpuHazardKind, GpuResourceBinding, GpuResourceHazard, GpuResourceTarget,
};
pub use hash::{sha256_bytes, sha256_hex, sha256_u32_le_hex};
pub use ir::{
    GpuAddressSpace, GpuAtomicOp, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuCollectiveOp, GpuConst,
    GpuConstId, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId, GpuGlobalVar, GpuIoBinding,
    GpuLiteral, GpuMathFn, GpuModule, GpuParam, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuReturn,
    GpuSampleMode, GpuScalar, GpuShuffleMode, GpuSoaVertexColumn, GpuSpan, GpuStage, GpuStmt,
    GpuStorageFormat, GpuStructDef, GpuStructField, GpuStructId, GpuSubgroupOp, GpuTextureKind,
    GpuType, GpuUnaryOp, GpuVecSize, PointwiseDispatch,
};
pub use layout::{
    align_up, build_binding_manifest, compute_struct_layout, compute_type_layout, BindingManifest,
    FieldLayout, LayoutRule, MetalBindingEntry, ResourceBindingEntry, ShaderEntryName,
    StorageColumnEntry, StructLayout, TypeLayout, UniformBindingEntry, UniformLayout,
    VertexColumnEntry,
};
pub use mps_gemm::{
    gemm_f32_cpu_oracle, gemm_f32_provider, GemmF32Output, GemmF32Request, GemmProvider,
    GemmProviderUsed, MPS_GEMM_PROVIDER_ID,
};
pub use naga_emit::{lower_and_emit, CompileOptions, EmittedShaders};
pub use native_rt::NativeGpuDriver;
pub use ptx::emit_ptx;
pub use race_check::validate_compute_races;
pub use ray_query::{
    emit_d3d12_ray_query_hlsl, emit_metal_ray_query_msl, emit_ray_query_shader,
    emit_vulkan_ray_query_spirv, emit_wgsl_ray_query, trace_ray_cpu, validate_ray_query_spec,
    RayDesc, RayHit, RayQueryArtifact, RayQueryFlags, RayQueryShaderSpec, RayQueryTarget, Triangle,
};
pub use reflection::{
    validate_bundle_reflection, validate_ptx_text, validate_spirv_words, ShaderReflectionRecord,
};
pub use resources::{
    BufferDesc, BufferUsage, ByteSpan, CancelReport, CompletionReport, CpuMutationReadiness,
    DeviceBufferHandle, DeviceEpoch, DeviceLossReport, DeviceRecoveryReport, EncoderId,
    FenceToken, GpuResourceTracker, HostMapAccess, HostMapHandle, MemoryKind, QueueId,
    ReadbackHandle, ResourceStats, SubmissionBinding, SubmissionHandle, SubmissionReport,
    SubresourceSpan, TransferKind,
};
pub use uniformity::{validate_barrier_uniformity, validate_derivative_uniformity};
pub use validate::{
    validate_gpu_module, validate_gpu_module_structural, validate_stage_link, BackendLimits,
};

/// End-to-end compilation result combining shader outputs and zero-copy binding metadata.
#[derive(Clone, Debug)]
pub struct CompiledGpuBundle {
    /// Zero-copy `std140`/`std430` + SoA column binding manifest.
    pub manifest: BindingManifest,
    /// Validated Naga IR + WGSL, SPIR-V, MSL, and HLSL outputs.
    pub shaders: EmittedShaders,
}

impl CompiledGpuBundle {
    /// Names of the actual validated draw stages in the emitted module.
    pub fn draw_entries(&self) -> (Option<&str>, Option<&str>) {
        let entry = |stage| self.manifest.entry_points.iter()
            .find(|f| f.stage == stage).map(|f| f.shader_name.as_str());
        (entry("vertex"), entry("fragment"))
    }
}

/// Validate a [`GpuModule`], build its SoA/uniform binding manifest, lower it to
/// Naga IR, run strict Naga validation, and emit WGSL, SPIR-V, MSL, and HLSL.
pub fn compile_gpu_module(
    module: &GpuModule,
    limits: &BackendLimits,
    options: &CompileOptions,
) -> Result<CompiledGpuBundle, GpuError> {
    validate_gpu_module(module, limits)?;
    let mut manifest = build_binding_manifest(module)?;
    let shaders = lower_and_emit(module, options)?;
    // Naga 24's WGSL parser does not recognize `enable subgroups;` (which we prepend
    // for spec-compliant browser WebGPU/Tint compilers).
    let wgsl_for_naga = shaders
        .wgsl
        .strip_prefix("enable subgroups;\n")
        .unwrap_or(&shaders.wgsl);
    let wgsl = naga::front::wgsl::parse_str(wgsl_for_naga).map_err(|error|
        GpuError::with_context(GpuErrorKind::WgslRoundTrip, &module.name,
            error.emit_to_string(wgsl_for_naga)))?;
    let count = manifest.entry_points.len();
    if wgsl.entry_points.len() != count || shaders.msl_entry_names.len() != count
        || shaders.hlsl_entry_names.len() != count {
        return Err(GpuError::with_context(GpuErrorKind::BackendEmit, &module.name,
            "shader backends emitted different entry point counts"));
    }
    let mut names = std::collections::HashMap::new();
    let mut metal_names = std::collections::HashMap::new();
    for (index, entry) in manifest.entry_points.iter_mut().enumerate() {
        let wgsl_entry = &wgsl.entry_points[index];
        let stage = match wgsl_entry.stage {
            naga::ShaderStage::Vertex => "vertex",
            naga::ShaderStage::Fragment => "fragment",
            naga::ShaderStage::Compute => "compute",
        };
        if stage != entry.stage {
            return Err(GpuError::with_context(GpuErrorKind::BackendEmit, &module.name,
                "shader backend changed entry point order or stage"));
        }
        let raw_name = entry.shader_name.clone();
        entry.shader_name.clone_from(&wgsl_entry.name);
        entry.msl_name.clone_from(&shaders.msl_entry_names[index]);
        entry.hlsl_name.clone_from(&shaders.hlsl_entry_names[index]);
        if names.insert(entry.source_name.clone(), entry.shader_name.clone()).is_some() {
            return Err(GpuError::with_context(GpuErrorKind::Validation, &module.name,
                "duplicate shader entry point names"));
        }
        metal_names.insert(raw_name, entry.msl_name.clone());
        metal_names.insert(entry.source_name.clone(), entry.msl_name.clone());
    }
    let binding_entries = manifest.resources.iter_mut().map(|r| &mut r.entries)
        .chain(manifest.uniforms.iter_mut().map(|u| &mut u.entries))
        .chain(manifest.storage_columns.iter_mut().map(|s| &mut s.entries));
    for entries in binding_entries {
        for name in entries {
            *name = names.get(name).cloned().ok_or_else(||
                GpuError::with_context(GpuErrorKind::BackendEmit, &module.name,
                    "resource references an unknown shader entry point"))?;
        }
    }
    manifest.spirv_combined_samplers.clone_from(&shaders.spirv_combined_samplers);
    manifest.metal_bindings = shaders.msl_bindings.clone();
    for binding in &mut manifest.metal_bindings {
        binding.entry = metal_names.get(&binding.entry).cloned().ok_or_else(||
            GpuError::with_context(GpuErrorKind::BackendEmit, &module.name,
                "Metal binding references an unknown shader entry point"))?;
    }
    Ok(CompiledGpuBundle { manifest, shaders })
}
