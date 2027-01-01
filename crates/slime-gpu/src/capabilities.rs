//! Checked GPU backend identity, hardware class, limits, and modern feature contracts.
//!
//! Unsupported required features fail explicitly with [`GpuErrorKind::Unsupported`]
//! (`E_GPU_UNSUPPORTED`). Optional features resolve explicitly into either native
//! hardware execution or a named portable fallback; silent downgrades are forbidden.

use std::fmt;

use crate::error::{GpuError, GpuErrorKind};
use crate::validate::BackendLimits;

/// Execution backend kind selectable behind the shared GPU contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GpuBackendKind {
    /// Apple Metal (MSL) physical native backend.
    Metal,
    /// Vulkan (SPIR-V) native backend.
    Vulkan,
    /// Direct3D 12 (HLSL/DXIL) native backend.
    D3D12,
    /// Browser or host WebGPU (WGSL) backend.
    WebGpu,
    /// Browser WebGL2 (GLSL ES 3.00) graphics export backend.
    WebGl2,
    /// Direct NVIDIA PTX kernel backend.
    Ptx,
    /// Deterministic software CPU oracle (cannot certify hardware rows).
    CpuOracle,
}

impl GpuBackendKind {
    /// Stable lowercase backend identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metal => "metal",
            Self::Vulkan => "vulkan",
            Self::D3D12 => "d3d12",
            Self::WebGpu => "webgpu",
            Self::WebGl2 => "webgl2",
            Self::Ptx => "ptx",
            Self::CpuOracle => "cpu_oracle",
        }
    }
}

/// Hardware classification distinguishing physical GPUs from software adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuDeviceClass {
    /// Physical integrated GPU (e.g. Apple Silicon, Intel iGPU, AMD APU).
    IntegratedGpu,
    /// Physical discrete GPU (dedicated card).
    DiscreteGpu,
    /// Paravirtualized / cloud virtual GPU adapter.
    VirtualGpu,
    /// Software CPU rasterizer/compute driver (e.g. Lavapipe, SwiftShader, WARP, Oracle).
    SoftwareCpu,
    /// Unclassified adapter.
    Unknown,
}

impl GpuDeviceClass {
    /// Stable uppercase identifier matching Vulkan reporting conventions.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IntegratedGpu => "INTEGRATED_GPU",
            Self::DiscreteGpu => "DISCRETE_GPU",
            Self::VirtualGpu => "VIRTUAL_GPU",
            Self::SoftwareCpu => "CPU",
            Self::Unknown => "UNKNOWN",
        }
    }

    /// True only for real physical integrated or discrete GPU silicon.
    pub const fn is_physical_gpu(self) -> bool {
        matches!(self, Self::IntegratedGpu | Self::DiscreteGpu)
    }
}

/// Bitset of modern GPU capabilities negotiated explicitly per device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GpuFeatureFlags(pub u32);

impl GpuFeatureFlags {
    /// No optional modern features.
    pub const NONE: Self = Self(0);
    /// Subgroup / warp / simdgroup execution and built-ins.
    pub const SUBGROUPS: Self = Self(1 << 0);
    /// Subgroup ballot (`subgroupBallot` / `simd_ballot`).
    pub const SUBGROUP_BALLOT: Self = Self(1 << 1);
    /// Subgroup reductions and scans (`subgroupAdd`, `subgroupExclusiveAdd`, etc.).
    pub const SUBGROUP_ARITHMETIC: Self = Self(1 << 2);
    /// Subgroup shuffle/broadcast operations.
    pub const SUBGROUP_SHUFFLE: Self = Self(1 << 3);
    /// 32-bit unsigned storage/workgroup atomics.
    pub const STORAGE_ATOMICS_U32: Self = Self(1 << 4);
    /// 32-bit signed storage/workgroup atomics.
    pub const STORAGE_ATOMICS_I32: Self = Self(1 << 5);
    /// 32-bit float storage atomics (add/sub/exchange).
    pub const STORAGE_ATOMICS_F32: Self = Self(1 << 6);
    /// Native IEEE-754 binary16 (`f16` / `half`) arithmetic and storage.
    pub const HALF_FLOAT: Self = Self(1 << 7);
    /// Writable/readable storage textures (`texture_storage_2d`).
    pub const STORAGE_TEXTURES: Self = Self(1 << 8);
    /// Hardware matrix units (`simdgroup_matrix` / cooperative matrix / WMMA / MMA).
    pub const MATRIX_UNITS: Self = Self(1 << 9);
    /// Indirect compute dispatch from a GPU-resident argument buffer.
    pub const INDIRECT_DISPATCH: Self = Self(1 << 10);
    /// Non-blocking fence/ticket-based asynchronous readback.
    pub const ASYNC_READBACK: Self = Self(1 << 11);
    /// Hardware GPU timestamp/timing queries.
    pub const TIMESTAMP_QUERY: Self = Self(1 << 12);
    /// Multiple independent command queues with fence synchronization.
    pub const MULTI_QUEUE: Self = Self(1 << 13);
    /// Native IEEE-754 binary64 (`f64`).
    pub const FLOAT64: Self = Self(1 << 14);
    /// Native 64-bit integer (`i64`/`u64`).
    pub const INT64: Self = Self(1 << 15);
    /// Hardware ray-query acceleration (`metal::raytracing::intersector`, `VK_KHR_ray_query`, DXR 1.1 Tier 1.1).
    pub const RAY_QUERY: Self = Self(1 << 16);

    /// Combine two feature flag sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// True if every bit in `required` is set in `self`.
    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }

    /// Bits present in `self` that are absent in `other`.
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// True if no flags are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Ordered `(flag, name)` catalog of every feature bit.
    pub const ALL: &'static [(Self, &'static str)] = &[
        (Self::SUBGROUPS, "subgroups"),
        (Self::SUBGROUP_BALLOT, "subgroup_ballot"),
        (Self::SUBGROUP_ARITHMETIC, "subgroup_arithmetic"),
        (Self::SUBGROUP_SHUFFLE, "subgroup_shuffle"),
        (Self::STORAGE_ATOMICS_U32, "storage_atomics_u32"),
        (Self::STORAGE_ATOMICS_I32, "storage_atomics_i32"),
        (Self::STORAGE_ATOMICS_F32, "storage_atomics_f32"),
        (Self::HALF_FLOAT, "half_float"),
        (Self::STORAGE_TEXTURES, "storage_textures"),
        (Self::MATRIX_UNITS, "matrix_units"),
        (Self::INDIRECT_DISPATCH, "indirect_dispatch"),
        (Self::ASYNC_READBACK, "async_readback"),
        (Self::TIMESTAMP_QUERY, "timestamp_query"),
        (Self::MULTI_QUEUE, "multi_queue"),
        (Self::FLOAT64, "float64"),
        (Self::INT64, "int64"),
        (Self::RAY_QUERY, "ray_query"),
    ];

    /// List human-readable names of every enabled bit.
    pub fn names(self) -> Vec<&'static str> {
        Self::ALL
            .iter()
            .filter_map(|&(flag, name)| self.contains(flag).then_some(name))
            .collect()
    }
}

impl fmt::Display for GpuFeatureFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.names();
        if names.is_empty() {
            f.write_str("none")
        } else {
            f.write_str(&names.join(", "))
        }
    }
}

/// Complete device limits extending [`BackendLimits`] with runtime execution bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuDeviceLimits {
    /// Core shader/workgroup limits validated before emission.
    pub shader: BackendLimits,
    /// Maximum single buffer allocation size in bytes.
    pub max_buffer_bytes: u64,
    /// Maximum storage buffer binding size in bytes.
    pub max_storage_binding_bytes: u64,
    /// Maximum compute workgroup dispatch count per dimension.
    pub max_dispatch_workgroups_per_dim: u32,
    /// Hardware subgroup / warp / simdgroup width (0 if unknown or unsupported).
    pub subgroup_size: u32,
    /// Maximum independent queues exposed by this runtime.
    pub max_queues: u32,
}

impl Default for GpuDeviceLimits {
    fn default() -> Self {
        Self {
            shader: BackendLimits::default(),
            max_buffer_bytes: 256 * 1024 * 1024,
            max_storage_binding_bytes: 128 * 1024 * 1024,
            max_dispatch_workgroups_per_dim: 65_535,
            subgroup_size: 0,
            max_queues: 1,
        }
    }
}

/// Recorded device/driver/limits/capability identity for provenance and evidence logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDeviceInfo {
    /// Backend family used to execute work.
    pub backend: GpuBackendKind,
    /// Human-readable adapter name.
    pub device_name: String,
    /// Vendor string (e.g. `"Apple"`, `"NVIDIA"`, `"AMD"`, `"Intel"`).
    pub vendor: String,
    /// PCI or platform vendor identifier (`0` if unavailable).
    pub vendor_id: u32,
    /// PCI or platform device identifier (`0` if unavailable).
    pub device_id: u32,
    /// Microarchitecture or GPU family string.
    pub architecture: String,
    /// Driver / API version string (e.g. `"Metal 4"`, `"Vulkan 1.3.275"`).
    pub driver_version: String,
    /// Hardware vs software classification.
    pub device_class: GpuDeviceClass,
    /// Verified runtime limits.
    pub limits: GpuDeviceLimits,
    /// Capabilities natively supported by this device and runtime.
    pub features: GpuFeatureFlags,
}

impl GpuDeviceInfo {
    /// True only when executing on a real integrated or discrete GPU adapter.
    pub const fn is_physical_hardware(&self) -> bool {
        self.device_class.is_physical_gpu()
    }
}

/// Explicit feature request separating mandatory features from fallback-eligible ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeatureRequest {
    /// Features that MUST be natively supported; absence fails with `E_GPU_UNSUPPORTED`.
    pub required: GpuFeatureFlags,
    /// Features used natively when present or mapped explicitly to a portable fallback.
    pub optional: GpuFeatureFlags,
}

/// Portable fallback selected explicitly when an optional feature is absent on a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FeatureFallback {
    /// Emulate subgroup ops using `@workgroup_var` tree reduction/scan and barriers.
    WorkgroupTree,
    /// Emulate `f16` arithmetic using `f32` rounded via `quantizeToF16`.
    Float32QuantizedToF16,
    /// Lower matrix-unit multiply-add to portable tiled `f32` matmul.
    TiledF32Matmul,
    /// Emulate storage textures using tightly packed row-major storage buffers.
    LinearStorageBuffer,
    /// Fall back from multi-queue execution to serialized single-queue FIFO ordering.
    SingleQueueFifo,
    /// Fall back from async hardware readback to synchronous staging map.
    SynchronousReadback,
    /// Fall back from indirect dispatch to host-computed dispatch counts.
    HostComputedDispatch,
    /// Fall back from GPU timestamps to disabled timing (`None`).
    NoHardwareTimestamps,
    /// Fall back from native `f64`/`i64` to 32-bit `vec2<u32>` software emulation.
    Emulated64Bit,
    /// Fall back from hardware ray queries to explicit portable software-BVH traversal.
    SoftwareBvh,
    /// Fallback for software/emulated atomics (only valid when explicitly requested).
    UnsupportedNoFallback,
}

impl FeatureFallback {
    /// Short identifier for logs and reflection records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkgroupTree => "workgroup_tree",
            Self::Float32QuantizedToF16 => "f32_quantized_to_f16",
            Self::TiledF32Matmul => "tiled_f32_matmul",
            Self::LinearStorageBuffer => "linear_storage_buffer",
            Self::SingleQueueFifo => "single_queue_fifo",
            Self::SynchronousReadback => "synchronous_readback",
            Self::HostComputedDispatch => "host_computed_dispatch",
            Self::NoHardwareTimestamps => "no_hardware_timestamps",
            Self::Emulated64Bit => "emulated_64bit",
            Self::SoftwareBvh => "software_bvh",
            Self::UnsupportedNoFallback => "unsupported_no_fallback",
        }
    }
}

/// Hardware vs software-BVH classification for ray-query execution on a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RayQuerySupport {
    /// Native hardware ray-query API available on the device.
    Hardware {
        /// Minimum backend API / hardware requirement string.
        api_requirement: &'static str,
    },
    /// No native ray-query hardware; only explicit software-BVH fallback is available.
    SoftwareBvhFallback,
}

/// Report whether `device` exposes native hardware ray queries or only software-BVH fallback.
pub const fn ray_query_support(device: &GpuDeviceInfo) -> RayQuerySupport {
    if !device.features.contains(GpuFeatureFlags::RAY_QUERY) {
        return RayQuerySupport::SoftwareBvhFallback;
    }
    match device.backend {
        GpuBackendKind::Metal => RayQuerySupport::Hardware {
            api_requirement: "Metal 2.4+ (Apple7+)",
        },
        GpuBackendKind::Vulkan => RayQuerySupport::Hardware {
            api_requirement: "Vulkan VK_KHR_ray_query",
        },
        GpuBackendKind::D3D12 => RayQuerySupport::Hardware {
            api_requirement: "D3D12 DXR 1.1 Tier 1.1",
        },
        GpuBackendKind::WebGpu
        | GpuBackendKind::WebGl2
        | GpuBackendKind::Ptx
        | GpuBackendKind::CpuOracle => RayQuerySupport::SoftwareBvhFallback,
    }
}

/// Resolved capability negotiation outcome for a device + request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeaturePlan {
    /// Features enabled directly on hardware/native driver.
    pub native_enabled: GpuFeatureFlags,
    /// Optional features absent on the device paired with their explicit fallback strategy.
    pub fallbacks: Vec<(GpuFeatureFlags, &'static str, FeatureFallback)>,
}

/// Map a single feature bit to its canonical portable fallback, if one exists.
pub const fn portable_fallback_for(flag: GpuFeatureFlags) -> FeatureFallback {
    match flag.0 {
        x if x == GpuFeatureFlags::SUBGROUPS.0
            || x == GpuFeatureFlags::SUBGROUP_BALLOT.0
            || x == GpuFeatureFlags::SUBGROUP_ARITHMETIC.0
            || x == GpuFeatureFlags::SUBGROUP_SHUFFLE.0 =>
        {
            FeatureFallback::WorkgroupTree
        }
        x if x == GpuFeatureFlags::HALF_FLOAT.0 => FeatureFallback::Float32QuantizedToF16,
        x if x == GpuFeatureFlags::MATRIX_UNITS.0 => FeatureFallback::TiledF32Matmul,
        x if x == GpuFeatureFlags::STORAGE_TEXTURES.0 => FeatureFallback::LinearStorageBuffer,
        x if x == GpuFeatureFlags::MULTI_QUEUE.0 => FeatureFallback::SingleQueueFifo,
        x if x == GpuFeatureFlags::ASYNC_READBACK.0 => FeatureFallback::SynchronousReadback,
        x if x == GpuFeatureFlags::INDIRECT_DISPATCH.0 => FeatureFallback::HostComputedDispatch,
        x if x == GpuFeatureFlags::TIMESTAMP_QUERY.0 => FeatureFallback::NoHardwareTimestamps,
        x if x == GpuFeatureFlags::FLOAT64.0 || x == GpuFeatureFlags::INT64.0 => {
            FeatureFallback::Emulated64Bit
        }
        x if x == GpuFeatureFlags::RAY_QUERY.0 => FeatureFallback::SoftwareBvh,
        _ => FeatureFallback::UnsupportedNoFallback,
    }
}

/// Validate a [`FeatureRequest`] against `device` without silent fallback.
pub fn resolve_feature_plan(
    device: &GpuDeviceInfo,
    request: FeatureRequest,
) -> Result<FeaturePlan, GpuError> {
    let missing_required = request.required.difference(device.features);
    if !missing_required.is_empty() {
        return Err(GpuError::with_context(
            GpuErrorKind::Unsupported,
            format!("{} ({})", device.backend.as_str(), device.device_name),
            format!("missing required GPU feature(s): {missing_required}"),
        ));
    }
    let mut native_enabled = request.required;
    let mut fallbacks = Vec::new();
    for &(flag, name) in GpuFeatureFlags::ALL {
        if !request.optional.contains(flag) {
            continue;
        }
        if device.features.contains(flag) {
            native_enabled = native_enabled.union(flag);
        } else {
            let fb = portable_fallback_for(flag);
            if fb == FeatureFallback::UnsupportedNoFallback {
                return Err(GpuError::with_context(
                    GpuErrorKind::Unsupported,
                    format!("{} ({})", device.backend.as_str(), device.device_name),
                    format!("optional feature `{name}` has no portable fallback on this device"),
                ));
            }
            fallbacks.push((flag, name, fb));
        }
    }
    Ok(FeaturePlan {
        native_enabled,
        fallbacks,
    })
}

/// Infer the [`GpuFeatureFlags`] required by a [`crate::GpuModule`]'s IR constructs.
pub fn required_features_for_module(module: &crate::GpuModule) -> GpuFeatureFlags {
    use crate::ir::{GpuBuiltin, GpuExpr, GpuScalar, GpuStmt, GpuTextureKind, GpuType};

    fn walk_type(ty: &GpuType, flags: &mut GpuFeatureFlags) {
        match ty {
            GpuType::Scalar(GpuScalar::F16) | GpuType::Vector { scalar: GpuScalar::F16, .. } => {
                *flags = flags.union(GpuFeatureFlags::HALF_FLOAT);
            }
            GpuType::Atomic(GpuScalar::U32) => {
                *flags = flags.union(GpuFeatureFlags::STORAGE_ATOMICS_U32);
            }
            GpuType::Atomic(GpuScalar::I32) => {
                *flags = flags.union(GpuFeatureFlags::STORAGE_ATOMICS_I32);
            }
            GpuType::Atomic(GpuScalar::F32) => {
                *flags = flags.union(GpuFeatureFlags::STORAGE_ATOMICS_F32);
            }
            GpuType::Array { elem, .. } | GpuType::RuntimeArray { elem } => walk_type(elem, flags),
            GpuType::Texture(GpuTextureKind::Storage2d { .. }) => {
                *flags = flags.union(GpuFeatureFlags::STORAGE_TEXTURES);
            }
            _ => {}
        }
    }

    fn walk_expr(expr: &GpuExpr, flags: &mut GpuFeatureFlags) {
        match expr {
            GpuExpr::Located { expr, .. }
            | GpuExpr::Field { base: expr, .. }
            | GpuExpr::Swizzle { base: expr, .. }
            | GpuExpr::Unary { expr, .. } => walk_expr(expr, flags),
            GpuExpr::Cast { expr, to } | GpuExpr::Bitcast { expr, to } => {
                if *to == GpuScalar::F16 {
                    *flags = flags.union(GpuFeatureFlags::HALF_FLOAT);
                }
                walk_expr(expr, flags);
            }
            GpuExpr::Literal(crate::ir::GpuLiteral::F16(_)) => {
                *flags = flags.union(GpuFeatureFlags::HALF_FLOAT);
            }
            GpuExpr::Index { base, index } => {
                walk_expr(base, flags);
                walk_expr(index, flags);
            }
            GpuExpr::Binary { lhs, rhs, .. } => {
                walk_expr(lhs, flags);
                walk_expr(rhs, flags);
            }
            GpuExpr::VectorCompose { scalar, args, .. } => {
                if *scalar == GpuScalar::F16 {
                    *flags = flags.union(GpuFeatureFlags::HALF_FLOAT);
                }
                for a in args {
                    walk_expr(a, flags);
                }
            }
            GpuExpr::MatrixCompose { columns: args, .. }
            | GpuExpr::ArrayCompose { args, .. }
            | GpuExpr::StructCompose { args, .. }
            | GpuExpr::Math { args, .. }
            | GpuExpr::Call { args, .. } => {
                for a in args {
                    walk_expr(a, flags);
                }
            }
            GpuExpr::Sample { texture, sampler, args, .. } => {
                walk_expr(texture, flags);
                walk_expr(sampler, flags);
                for a in args {
                    walk_expr(a, flags);
                }
            }
            GpuExpr::Load { texture, coord, level } => {
                walk_expr(texture, flags);
                walk_expr(coord, flags);
                walk_expr(level, flags);
            }
            GpuExpr::Select { cond, then_val, else_val } => {
                walk_expr(cond, flags);
                walk_expr(then_val, flags);
                walk_expr(else_val, flags);
            }
            GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, ty } => {
                walk_type(ty, flags);
                walk_expr(cond, flags);
                walk_stmts(then_body, flags);
                walk_expr(then_value, flags);
                walk_stmts(else_body, flags);
                walk_expr(else_value, flags);
            }
            GpuExpr::Barrier(crate::ir::GpuBarrier::Subgroup) => {
                *flags = flags.union(GpuFeatureFlags::SUBGROUPS);
            }
            _ => {}
        }
    }

    fn walk_stmts(stmts: &[GpuStmt], flags: &mut GpuFeatureFlags) {
        for stmt in stmts {
            match stmt {
                GpuStmt::Let { ty, init, .. } => {
                    walk_type(ty, flags);
                    walk_expr(init, flags);
                }
                GpuStmt::Assign { target, value } => {
                    for p in &target.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = p {
                            walk_expr(idx, flags);
                        }
                    }
                    walk_expr(value, flags);
                }
                GpuStmt::If { cond, then_body, else_body } => {
                    walk_expr(cond, flags);
                    walk_stmts(then_body, flags);
                    walk_stmts(else_body, flags);
                }
                GpuStmt::Loop { body, continuing } => {
                    walk_stmts(body, flags);
                    walk_stmts(continuing, flags);
                }
                GpuStmt::For { init, cond, step, body } => {
                    if let Some(i) = init {
                        walk_stmts(std::slice::from_ref(i.as_ref()), flags);
                    }
                    walk_expr(cond, flags);
                    if let Some(s) = step {
                        walk_stmts(std::slice::from_ref(s.as_ref()), flags);
                    }
                    walk_stmts(body, flags);
                }
                GpuStmt::Barrier { barrier: crate::ir::GpuBarrier::Subgroup, .. } => {
                    *flags = flags.union(GpuFeatureFlags::SUBGROUPS);
                }
                GpuStmt::Atomic { target, value, compare, .. } => {
                    *flags = flags.union(GpuFeatureFlags::STORAGE_ATOMICS_U32);
                    for p in &target.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = p {
                            walk_expr(idx, flags);
                        }
                    }
                    walk_expr(value, flags);
                    if let Some(c) = compare {
                        walk_expr(c, flags);
                    }
                }
                GpuStmt::TextureStore { texture, coord, value } => {
                    *flags = flags.union(GpuFeatureFlags::STORAGE_TEXTURES);
                    walk_expr(texture, flags);
                    walk_expr(coord, flags);
                    walk_expr(value, flags);
                }
                GpuStmt::SubgroupBallot { predicate, .. } => {
                    *flags = flags
                        .union(GpuFeatureFlags::SUBGROUPS)
                        .union(GpuFeatureFlags::SUBGROUP_BALLOT);
                    if let Some(p) = predicate {
                        walk_expr(p, flags);
                    }
                }
                GpuStmt::SubgroupCollective { value, .. } => {
                    *flags = flags
                        .union(GpuFeatureFlags::SUBGROUPS)
                        .union(GpuFeatureFlags::SUBGROUP_ARITHMETIC);
                    walk_expr(value, flags);
                }
                GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                    *flags = flags
                        .union(GpuFeatureFlags::SUBGROUPS)
                        .union(GpuFeatureFlags::SUBGROUP_SHUFFLE);
                    walk_expr(value, flags);
                    if let Some(l) = lane_or_mask {
                        walk_expr(l, flags);
                    }
                }
                GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                    *flags = flags.union(GpuFeatureFlags::MATRIX_UNITS);
                    for p in [&dst.projections, &a.projections, &b.projections, &c.projections] {
                        for proj in p {
                            if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                                walk_expr(idx, flags);
                            }
                        }
                    }
                }
                GpuStmt::Return(Some(e)) | GpuStmt::Expr(e) => walk_expr(e, flags),
                _ => {}
            }
        }
    }

    let mut flags = module.required_features;
    for s in &module.structs {
        for f in &s.fields {
            walk_type(&f.ty, &mut flags);
        }
    }
    for g in &module.globals {
        walk_type(&g.ty, &mut flags);
    }
    for f in &module.functions {
        for p in &f.params {
            walk_type(&p.ty, &mut flags);
            if let Some(crate::ir::GpuIoBinding::Builtin(
                GpuBuiltin::SubgroupSize
                | GpuBuiltin::SubgroupInvocationId
                | GpuBuiltin::SubgroupId
                | GpuBuiltin::NumSubgroups,
            )) = p.binding
            {
                flags = flags.union(GpuFeatureFlags::SUBGROUPS);
            }
        }
        walk_type(&f.ret.ty, &mut flags);
        walk_stmts(&f.body, &mut flags);
    }
    flags
}
