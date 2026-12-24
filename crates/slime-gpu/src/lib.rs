//! Slime unified CPU/GPU shader IR, `std140`/`std430` layout engine,
//! zero-copy SoA binding manifest generator, and Naga multi-backend emitter
//! targeting **WGSL**, **SPIR-V**, **MSL**, and **HLSL**.

pub mod error;
pub mod ir;
pub mod layout;
pub mod naga_emit;
pub mod validate;

pub use error::{GpuError, GpuErrorKind};
pub use ir::{
    GpuAddressSpace, GpuBinaryOp, GpuBuiltin, GpuConst, GpuConstId, GpuExpr, GpuFuncId,
    GpuFunction, GpuGlobalId, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule,
    GpuParam, GpuPlace, GpuPlaceProj, GpuPlaceRoot, GpuReturn, GpuScalar, GpuSoaVertexColumn,
    GpuStage, GpuStmt, GpuStructDef, GpuStructField, GpuStructId, GpuType, GpuUnaryOp, GpuVecSize,
};
pub use layout::{
    align_up, build_binding_manifest, compute_struct_layout, compute_type_layout, BindingManifest,
    FieldLayout, LayoutRule, StorageColumnEntry, StructLayout, TypeLayout, UniformBindingEntry,
    VertexColumnEntry,
};
pub use naga_emit::{lower_and_emit, CompileOptions, EmittedShaders};
pub use validate::{validate_gpu_module, validate_stage_link, BackendLimits};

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
        let entry = |stage| self.shaders.naga_module.entry_points.iter()
            .find(|f| f.stage == stage).map(|f| f.name.as_str());
        (entry(naga::ShaderStage::Vertex), entry(naga::ShaderStage::Fragment))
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
    let manifest = build_binding_manifest(module)?;
    let shaders = lower_and_emit(module, options)?;
    Ok(CompiledGpuBundle { manifest, shaders })
}
