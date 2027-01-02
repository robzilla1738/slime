//! Hardware ray-query IR, multi-backend shader lowering (Metal 2.4+ MSL,
//! Vulkan `SPV_KHR_ray_query` SPIR-V 1.4, D3D12 DXR 1.1 HLSL, and portable WGSL software-BVH),
//! and deterministic CPU reference oracle (`Y07`).
//!
//! Requiring hardware ray queries on a device that does not advertise
//! [`GpuFeatureFlags::RAY_QUERY`] fails explicitly with [`GpuErrorKind::Unsupported`];
//! software-BVH lowering is selected only when explicitly requested.

use std::fmt::Write as _;

use spirv::{
    AddressingModel, BuiltIn, Capability, Decoration, ExecutionMode, ExecutionModel, FunctionControl,
    LoopControl, MemoryModel, Op, RayQueryIntersection, SelectionControl, StorageClass,
};

use crate::capabilities::{
    ray_query_support, FeatureFallback, GpuBackendKind, GpuDeviceInfo, RayQuerySupport,
};
use crate::error::{GpuError, GpuErrorKind};
use crate::reflection::validate_spirv_words;

/// Bitset flags controlling ray-query traversal behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RayQueryFlags(pub u32);

impl RayQueryFlags {
    /// Closest-hit traversal with no face culling.
    pub const NONE: Self = Self(0);
    /// Accept the first valid intersection encountered (shadow / occlusion queries).
    pub const TERMINATE_ON_FIRST_HIT: Self = Self(1 << 0);
    /// Cull back-facing triangles (counter-clockwise front face).
    pub const CULL_BACK_FACES: Self = Self(1 << 1);
    /// Cull front-facing triangles.
    pub const CULL_FRONT_FACES: Self = Self(1 << 2);

    /// True if all bits in `other` are set.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Combine two flag sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Typed ray descriptor matching GPU ABI layouts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayDesc {
    /// Ray origin in object/world space.
    pub origin: [f32; 3],
    /// Ray direction vector.
    pub dir: [f32; 3],
    /// Inclusive minimum hit distance (`>= 0.0`).
    pub t_min: f32,
    /// Inclusive maximum hit distance (`>= t_min`).
    pub t_max: f32,
}

/// Triangle primitive used by the CPU oracle and portable WGSL software-BVH kernel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Triangle {
    /// First vertex position.
    pub v0: [f32; 3],
    /// Second vertex position.
    pub v1: [f32; 3],
    /// Third vertex position.
    pub v2: [f32; 3],
    /// Stable primitive identifier used for deterministic tie-breaking.
    pub prim_id: u32,
}

/// Deterministic ray-query intersection result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// `true` iff a valid intersection was committed within `[t_min, t_max]`.
    pub hit: bool,
    /// Parametric distance along the ray (`0.0` on miss).
    pub t: f32,
    /// Primitive identifier (`u32::MAX` on miss).
    pub prim_id: u32,
    /// Barycentric coordinate `u` (`0.0` on miss).
    pub bary_u: f32,
    /// Barycentric coordinate `v` (`0.0` on miss).
    pub bary_v: f32,
}

impl RayHit {
    /// Canonical miss result.
    pub const fn miss() -> Self {
        Self {
            hit: false,
            t: 0.0,
            prim_id: u32::MAX,
            bary_u: 0.0,
            bary_v: 0.0,
        }
    }
}

/// Target lowering backend for a [`RayQueryShaderSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RayQueryTarget {
    /// Native Apple Metal 2.4+ (`metal::raytracing::intersector`) MSL compute kernel.
    MetalMsl,
    /// Native Vulkan 1.4 (`SPV_KHR_ray_query`) SPIR-V binary module.
    VulkanSpirv,
    /// Native Direct3D 12 DXR 1.1 (`RayQuery<...>`) HLSL compute shader (SM 6.5+).
    D3d12DxrHlsl,
    /// Portable WGSL Möller–Trumbore software-BVH compute kernel.
    WgslSoftwareBvh,
}

/// Declarative specification for emitting a ray-query compute shader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayQueryShaderSpec {
    /// Entry-point function identifier.
    pub entry_point: String,
    /// 1D compute workgroup width (`1..=1024`).
    pub workgroup_size: u32,
    /// Traversal flags controlling culling and early termination.
    pub flags: RayQueryFlags,
}

impl Default for RayQueryShaderSpec {
    fn default() -> Self {
        Self {
            entry_point: "ray_query_main".to_string(),
            workgroup_size: 64,
            flags: RayQueryFlags::NONE,
        }
    }
}

/// Lowered ray-query shader output for a chosen [`RayQueryTarget`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayQueryArtifact {
    /// Backend target emitted.
    pub target: RayQueryTarget,
    /// Metal MSL source when `target == RayQueryTarget::MetalMsl`.
    pub msl: Option<String>,
    /// SPIR-V 1.4 words when `target == RayQueryTarget::VulkanSpirv`.
    pub spirv: Option<Vec<u32>>,
    /// D3D12 DXR 1.1 HLSL source when `target == RayQueryTarget::D3d12DxrHlsl`.
    pub hlsl: Option<String>,
    /// WGSL source when `target == RayQueryTarget::WgslSoftwareBvh`.
    pub wgsl: Option<String>,
    /// Explicit fallback strategy when lowered to software BVH.
    pub fallback: Option<FeatureFallback>,
}

/// Validate a [`RayQueryShaderSpec`] before emission.
pub fn validate_ray_query_spec(spec: &RayQueryShaderSpec) -> Result<(), GpuError> {
    if spec.entry_point.is_empty() {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            "entry_point must not be empty",
        ));
    }
    let mut chars = spec.entry_point.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    if !first_ok || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            format!("invalid entry_point identifier `{}`", spec.entry_point),
        ));
    }
    const RESERVED_KEYWORDS: &[&str] = &[
        "return", "fn", "let", "var", "struct", "kernel", "device", "constant", "vertex",
        "fragment", "compute", "thread", "threadgroup", "workgroup", "storage", "uniform",
        "function", "if", "else", "for", "while", "loop", "break", "continue", "switch", "case",
        "default", "discard", "void", "bool", "int", "uint", "float", "double", "half", "char",
        "short", "long", "true", "false", "auto", "const", "static", "extern", "inline",
        "typedef", "typename", "using", "namespace", "class", "union", "enum", "template",
        "override", "private", "array", "ptr", "vec2", "vec3", "vec4", "mat2", "mat3", "mat4",
        "ray", "intersector",
    ];
    if RESERVED_KEYWORDS.contains(&spec.entry_point.as_str()) {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            format!(
                "entry_point `{}` is a reserved shader keyword",
                spec.entry_point
            ),
        ));
    }
    if spec.workgroup_size == 0 || spec.workgroup_size > 1024 {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            format!(
                "workgroup_size {} out of supported range 1..=1024",
                spec.workgroup_size
            ),
        ));
    }
    if spec.flags.contains(RayQueryFlags::CULL_BACK_FACES)
        && spec.flags.contains(RayQueryFlags::CULL_FRONT_FACES)
    {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            "CULL_BACK_FACES and CULL_FRONT_FACES are mutually exclusive",
        ));
    }
    let known = RayQueryFlags::TERMINATE_ON_FIRST_HIT.0
        | RayQueryFlags::CULL_BACK_FACES.0
        | RayQueryFlags::CULL_FRONT_FACES.0;
    if (spec.flags.0 & !known) != 0 {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            "ray_query",
            format!("unknown ray query flag bits: 0x{:x}", spec.flags.0 & !known),
        ));
    }
    Ok(())
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn vec3_finite(v: [f32; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

/// Deterministic CPU reference oracle for Möller–Trumbore ray-triangle traversal.
///
/// Rejects NaN/Inf rays, negative `t_min`, and `t_max < t_min` cleanly as misses.
/// Ties at equal `t` break deterministically by lowest `prim_id`.
pub fn trace_ray_cpu(ray: &RayDesc, tris: &[Triangle], flags: RayQueryFlags) -> RayHit {
    if !vec3_finite(ray.origin)
        || !vec3_finite(ray.dir)
        || !ray.t_min.is_finite()
        || !ray.t_max.is_finite()
        || ray.t_min < 0.0
        || ray.t_max < ray.t_min
        || dot3(ray.dir, ray.dir) == 0.0
    {
        return RayHit::miss();
    }
    const EPS: f32 = 1e-8;
    let cull_back = flags.contains(RayQueryFlags::CULL_BACK_FACES);
    let cull_front = flags.contains(RayQueryFlags::CULL_FRONT_FACES);
    let first_hit = flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT);

    let mut best = RayHit::miss();
    let mut best_t = ray.t_max;

    for tri in tris {
        if !vec3_finite(tri.v0) || !vec3_finite(tri.v1) || !vec3_finite(tri.v2) {
            continue;
        }
        let e1 = sub3(tri.v1, tri.v0);
        let e2 = sub3(tri.v2, tri.v0);
        let pvec = cross3(ray.dir, e2);
        let det = dot3(e1, pvec);
        if !det.is_finite() {
            continue;
        }
        if cull_back && det <= EPS {
            continue;
        }
        if cull_front && det >= -EPS {
            continue;
        }
        if det.abs() <= EPS {
            continue;
        }
        let inv_det = 1.0 / det;
        let tvec = sub3(ray.origin, tri.v0);
        let u = dot3(tvec, pvec) * inv_det;
        if !u.is_finite() || !(0.0..=1.0).contains(&u) {
            continue;
        }
        let qvec = cross3(tvec, e1);
        let v = dot3(ray.dir, qvec) * inv_det;
        if !v.is_finite() || v < 0.0 || u + v > 1.0 {
            continue;
        }
        let t = dot3(e2, qvec) * inv_det;
        if !t.is_finite() || t < ray.t_min || t > best_t {
            continue;
        }
        let better = !best.hit || t < best.t || (t == best.t && tri.prim_id < best.prim_id);
        if better {
            best = RayHit {
                hit: true,
                t,
                prim_id: tri.prim_id,
                bary_u: u,
                bary_v: v,
            };
            best_t = t;
            if first_hit {
                return best;
            }
        }
    }
    best
}

/// Emit a native Apple Metal 2.4+ ray-query compute kernel (`metal::raytracing::intersector`).
pub fn emit_metal_ray_query_msl(spec: &RayQueryShaderSpec) -> Result<String, GpuError> {
    validate_ray_query_spec(spec)?;
    let cull_expr = if spec.flags.contains(RayQueryFlags::CULL_BACK_FACES) {
        "triangle_cull_mode::back"
    } else if spec.flags.contains(RayQueryFlags::CULL_FRONT_FACES) {
        "triangle_cull_mode::front"
    } else {
        "triangle_cull_mode::none"
    };
    let any_hit = if spec.flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
        "true"
    } else {
        "false"
    };

    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Generated by slime-gpu ray_query (Metal 2.4+ hardware ray query)"
    );
    let _ = write!(
        out,
        r#"#include <metal_stdlib>
#include <metal_raytracing>
using namespace metal;
using namespace metal::raytracing;

struct RayDescGpu {{
    float4 origin_tmin;
    float4 dir_tmax;
}};

struct RayHitGpu {{
    uint hit;
    uint prim_id;
    float t;
    float bary_u;
    float bary_v;
    uint pad0;
    uint pad1;
    uint pad2;
}};

kernel void {entry}(
    primitive_acceleration_structure accel [[buffer(0)]],
    device const RayDescGpu* rays [[buffer(1)]],
    device RayHitGpu* hits [[buffer(2)]],
    constant uint& ray_count [[buffer(3)]],
    uint gid [[thread_position_in_grid]])
{{
    if (gid >= ray_count) {{
        return;
    }}
    RayDescGpu rd = rays[gid];
    float3 orig = rd.origin_tmin.xyz;
    float3 dir = rd.dir_tmax.xyz;
    float t_min = rd.origin_tmin.w;
    float t_max = rd.dir_tmax.w;

    RayHitGpu res;
    res.hit = 0u;
    res.prim_id = 0xffffffffu;
    res.t = 0.0f;
    res.bary_u = 0.0f;
    res.bary_v = 0.0f;
    res.pad0 = 0u;
    res.pad1 = 0u;
    res.pad2 = 0u;

    bool valid = all(isfinite(orig)) && all(isfinite(dir))
        && isfinite(t_min) && isfinite(t_max)
        && (t_min >= 0.0f) && (t_max >= t_min) && (dot(dir, dir) > 0.0f);
    if (!valid) {{
        hits[gid] = res;
        return;
    }}

    ray r(orig, dir, t_min, t_max);
    intersector<triangle_data> inter;
    inter.assume_geometry_type(geometry_type::triangle);
    inter.set_triangle_cull_mode({cull_expr});
    inter.accept_any_intersection({any_hit});

    auto hit = inter.intersect(r, accel);
    if (hit.type == intersection_type::triangle && isfinite(hit.distance)) {{
        res.hit = 1u;
        res.prim_id = hit.primitive_id;
        res.t = hit.distance;
        res.bary_u = hit.triangle_barycentric_coord.x;
        res.bary_v = hit.triangle_barycentric_coord.y;
    }}
    hits[gid] = res;
}}
"#,
        entry = spec.entry_point,
    );
    Ok(out)
}

struct SpvBuilder {
    next_id: u32,
    caps: Vec<u32>,
    exts: Vec<u32>,
    entry_points: Vec<u32>,
    exec_modes: Vec<u32>,
    decorations: Vec<u32>,
    types_consts_globals: Vec<u32>,
    func_code: Vec<u32>,
}

impl SpvBuilder {
    fn new() -> Self {
        Self {
            next_id: 1,
            caps: Vec::new(),
            exts: Vec::new(),
            entry_points: Vec::new(),
            exec_modes: Vec::new(),
            decorations: Vec::new(),
            types_consts_globals: Vec::new(),
            func_code: Vec::new(),
        }
    }

    fn id(&mut self) -> u32 {
        let out = self.next_id;
        self.next_id += 1;
        out
    }

    fn push_inst(buf: &mut Vec<u32>, op: Op, operands: &[u32]) {
        let word_count = (1 + operands.len()) as u32;
        buf.push((word_count << 16) | (op as u32));
        buf.extend_from_slice(operands);
    }

    fn encode_str(s: &str) -> Vec<u32> {
        let bytes = s.as_bytes();
        let word_len = bytes.len() / 4 + 1;
        let mut out = vec![0u32; word_len];
        for (i, &b) in bytes.iter().enumerate() {
            out[i / 4] |= u32::from(b) << ((i % 4) * 8);
        }
        out
    }

    fn finish(self) -> Vec<u32> {
        let mut out = Vec::new();
        // SPIR-V 1.4 header
        out.extend([0x0723_0203, 0x0001_0400, 0x0000_0000, self.next_id, 0]);
        out.extend(self.caps);
        out.extend(self.exts);
        Self::push_inst(
            &mut out,
            Op::MemoryModel,
            &[AddressingModel::Logical as u32, MemoryModel::GLSL450 as u32],
        );
        out.extend(self.entry_points);
        out.extend(self.exec_modes);
        out.extend(self.decorations);
        out.extend(self.types_consts_globals);
        out.extend(self.func_code);
        out
    }
}

/// Emit a Vulkan SPIR-V 1.4 binary module declaring `OpCapability RayQueryKHR`
/// and `OpExtension "SPV_KHR_ray_query"` with full ray-query traversal instructions.
pub fn emit_vulkan_ray_query_spirv(spec: &RayQueryShaderSpec) -> Result<Vec<u32>, GpuError> {
    validate_ray_query_spec(spec)?;

    let mut b = SpvBuilder::new();
    SpvBuilder::push_inst(&mut b.caps, Op::Capability, &[Capability::Shader as u32]);
    SpvBuilder::push_inst(
        &mut b.caps,
        Op::Capability,
        &[Capability::RayQueryKHR as u32],
    );
    SpvBuilder::push_inst(
        &mut b.exts,
        Op::Extension,
        &SpvBuilder::encode_str("SPV_KHR_ray_query"),
    );

    // Core scalar/vector/ray-query types.
    let ty_void = b.id();
    let ty_bool = b.id();
    let ty_v4bool = b.id();
    let ty_u32 = b.id();
    let ty_f32 = b.id();
    let ty_v2f32 = b.id();
    let ty_v3f32 = b.id();
    let ty_v3u32 = b.id();
    let ty_v4f32 = b.id();
    let ty_fn_void = b.id();
    let ty_accel = b.id();
    let ty_ray_query = b.id();
    let ty_ray_desc = b.id();
    let ty_ray_arr = b.id();
    let ty_ray_buf = b.id();
    let ty_hit_desc = b.id();
    let ty_hit_arr = b.id();
    let ty_hit_buf = b.id();
    let ty_params = b.id();

    let ptr_in_v3u32 = b.id();
    let ptr_uc_accel = b.id();
    let ptr_sb_ray_buf = b.id();
    let ptr_sb_hit_buf = b.id();
    let ptr_uni_params = b.id();
    let ptr_uni_u32 = b.id();
    let ptr_sb_v4f32 = b.id();
    let ptr_sb_u32 = b.id();
    let ptr_sb_f32 = b.id();
    let ptr_fn_rq = b.id();

    SpvBuilder::push_inst(&mut b.types_consts_globals, Op::TypeVoid, &[ty_void]);
    SpvBuilder::push_inst(&mut b.types_consts_globals, Op::TypeBool, &[ty_bool]);
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeVector,
        &[ty_v4bool, ty_bool, 4],
    );
    SpvBuilder::push_inst(&mut b.types_consts_globals, Op::TypeInt, &[ty_u32, 32, 0]);
    SpvBuilder::push_inst(&mut b.types_consts_globals, Op::TypeFloat, &[ty_f32, 32]);
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeVector,
        &[ty_v2f32, ty_f32, 2],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeVector,
        &[ty_v3f32, ty_f32, 3],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeVector,
        &[ty_v3u32, ty_u32, 3],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeVector,
        &[ty_v4f32, ty_f32, 4],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeFunction,
        &[ty_fn_void, ty_void],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeAccelerationStructureKHR,
        &[ty_accel],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeRayQueryKHR,
        &[ty_ray_query],
    );

    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeStruct,
        &[ty_ray_desc, ty_v4f32, ty_v4f32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeRuntimeArray,
        &[ty_ray_arr, ty_ray_desc],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeStruct,
        &[ty_ray_buf, ty_ray_arr],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeStruct,
        &[ty_hit_desc, ty_u32, ty_u32, ty_f32, ty_f32, ty_f32, ty_u32, ty_u32, ty_u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeRuntimeArray,
        &[ty_hit_arr, ty_hit_desc],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeStruct,
        &[ty_hit_buf, ty_hit_arr],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypeStruct,
        &[ty_params, ty_u32],
    );

    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_in_v3u32, StorageClass::Input as u32, ty_v3u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_uc_accel, StorageClass::UniformConstant as u32, ty_accel],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_sb_ray_buf, StorageClass::StorageBuffer as u32, ty_ray_buf],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_sb_hit_buf, StorageClass::StorageBuffer as u32, ty_hit_buf],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_uni_params, StorageClass::Uniform as u32, ty_params],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_uni_u32, StorageClass::Uniform as u32, ty_u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_sb_v4f32, StorageClass::StorageBuffer as u32, ty_v4f32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_sb_u32, StorageClass::StorageBuffer as u32, ty_u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_sb_f32, StorageClass::StorageBuffer as u32, ty_f32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::TypePointer,
        &[ptr_fn_rq, StorageClass::Function as u32, ty_ray_query],
    );

    // Constants.
    let c_u32_0 = b.id();
    let c_u32_1 = b.id();
    let c_u32_2 = b.id();
    let c_u32_3 = b.id();
    let c_u32_4 = b.id();
    let c_u32_5 = b.id();
    let c_u32_6 = b.id();
    let c_u32_7 = b.id();
    let c_u32_mask = b.id();
    let c_u32_miss = b.id();
    let c_u32_flags = b.id();
    let c_u32_committed = b.id();
    let c_u32_tri = b.id();
    let c_f32_0 = b.id();
    let mut spv_flags = 0u32;
    if spec.flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
        spv_flags |= 0x04; // TerminateOnFirstHitKHR
    }
    if spec.flags.contains(RayQueryFlags::CULL_BACK_FACES) {
        spv_flags |= 0x10; // CullBackFacingTrianglesKHR
    }
    if spec.flags.contains(RayQueryFlags::CULL_FRONT_FACES) {
        spv_flags |= 0x20; // CullFrontFacingTrianglesKHR
    }

    for (cid, val) in [
        (c_u32_0, 0u32),
        (c_u32_1, 1),
        (c_u32_2, 2),
        (c_u32_3, 3),
        (c_u32_4, 4),
        (c_u32_5, 5),
        (c_u32_6, 6),
        (c_u32_7, 7),
        (c_u32_mask, 0xff),
        (c_u32_miss, u32::MAX),
        (c_u32_flags, spv_flags),
        (
            c_u32_committed,
            RayQueryIntersection::RayQueryCommittedIntersectionKHR as u32,
        ),
        (c_u32_tri, 1), // RayQueryCommittedIntersectionTriangleKHR
    ] {
        SpvBuilder::push_inst(&mut b.types_consts_globals, Op::Constant, &[ty_u32, cid, val]);
    }
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Constant,
        &[ty_f32, c_f32_0, 0.0f32.to_bits()],
    );

    // Interface variables.
    let v_gid = b.id();
    let v_accel = b.id();
    let v_rays = b.id();
    let v_hits = b.id();
    let v_params = b.id();
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Variable,
        &[ptr_in_v3u32, v_gid, StorageClass::Input as u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Variable,
        &[ptr_uc_accel, v_accel, StorageClass::UniformConstant as u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Variable,
        &[ptr_sb_ray_buf, v_rays, StorageClass::StorageBuffer as u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Variable,
        &[ptr_sb_hit_buf, v_hits, StorageClass::StorageBuffer as u32],
    );
    SpvBuilder::push_inst(
        &mut b.types_consts_globals,
        Op::Variable,
        &[ptr_uni_params, v_params, StorageClass::Uniform as u32],
    );

    // Decorations.
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[v_gid, Decoration::BuiltIn as u32, BuiltIn::GlobalInvocationId as u32],
    );
    for (var, binding) in [(v_accel, 0u32), (v_rays, 1), (v_hits, 2), (v_params, 3)] {
        SpvBuilder::push_inst(
            &mut b.decorations,
            Op::Decorate,
            &[var, Decoration::DescriptorSet as u32, 0],
        );
        SpvBuilder::push_inst(
            &mut b.decorations,
            Op::Decorate,
            &[var, Decoration::Binding as u32, binding],
        );
    }
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[ty_params, Decoration::Block as u32],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::MemberDecorate,
        &[ty_params, 0, Decoration::Offset as u32, 0],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::MemberDecorate,
        &[ty_ray_desc, 0, Decoration::Offset as u32, 0],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::MemberDecorate,
        &[ty_ray_desc, 1, Decoration::Offset as u32, 16],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[ty_ray_arr, Decoration::ArrayStride as u32, 32],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[ty_ray_buf, Decoration::Block as u32],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::MemberDecorate,
        &[ty_ray_buf, 0, Decoration::Offset as u32, 0],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[v_rays, Decoration::NonWritable as u32],
    );
    for (member, off) in [
        (0u32, 0u32),
        (1, 4),
        (2, 8),
        (3, 12),
        (4, 16),
        (5, 20),
        (6, 24),
        (7, 28),
    ] {
        SpvBuilder::push_inst(
            &mut b.decorations,
            Op::MemberDecorate,
            &[ty_hit_desc, member, Decoration::Offset as u32, off],
        );
    }
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[ty_hit_arr, Decoration::ArrayStride as u32, 32],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::Decorate,
        &[ty_hit_buf, Decoration::Block as u32],
    );
    SpvBuilder::push_inst(
        &mut b.decorations,
        Op::MemberDecorate,
        &[ty_hit_buf, 0, Decoration::Offset as u32, 0],
    );

    // Entry point & execution mode (SPIR-V 1.4 includes all referenced globals).
    let fn_id = b.id();
    let mut ep = vec![ExecutionModel::GLCompute as u32, fn_id];
    ep.extend(SpvBuilder::encode_str(&spec.entry_point));
    ep.extend([v_gid, v_accel, v_rays, v_hits, v_params]);
    SpvBuilder::push_inst(&mut b.entry_points, Op::EntryPoint, &ep);
    SpvBuilder::push_inst(
        &mut b.exec_modes,
        Op::ExecutionMode,
        &[fn_id, ExecutionMode::LocalSize as u32, spec.workgroup_size, 1, 1],
    );

    // Function body (structured CFG: bounds check -> ray validity guard -> traversal loop -> hit/miss).
    let lbl_entry = b.id();
    let lbl_in_bounds = b.id();
    let lbl_trace = b.id();
    let lbl_loop = b.id();
    let lbl_loop_body = b.id();
    let lbl_loop_cont = b.id();
    let lbl_after_loop = b.id();
    let lbl_hit = b.id();
    let lbl_miss = b.id();
    let lbl_exit_hit = b.id();
    let lbl_miss_invalid = b.id();
    let lbl_merge_valid = b.id();
    let lbl_exit = b.id();

    let v_rq = b.id();
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::Function,
        &[ty_void, fn_id, FunctionControl::NONE.bits(), ty_fn_void],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_entry]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::Variable,
        &[ptr_fn_rq, v_rq, StorageClass::Function as u32],
    );

    let gid_vec = b.id();
    let gid_x = b.id();
    let p_count = b.id();
    let ray_count = b.id();
    let in_bounds = b.id();
    SpvBuilder::push_inst(&mut b.func_code, Op::Load, &[ty_v3u32, gid_vec, v_gid]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::CompositeExtract,
        &[ty_u32, gid_x, gid_vec, 0],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::AccessChain,
        &[ptr_uni_u32, p_count, v_params, c_u32_0],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Load, &[ty_u32, ray_count, p_count]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::ULessThan,
        &[ty_bool, in_bounds, gid_x, ray_count],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::SelectionMerge,
        &[lbl_exit, SelectionControl::NONE.bits()],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::BranchConditional,
        &[in_bounds, lbl_in_bounds, lbl_exit],
    );

    // In-bounds block: load ray and validate finiteness/bounds/direction before RayQueryInitializeKHR.
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_in_bounds]);
    let p_r0 = b.id();
    let r0 = b.id();
    let p_r1 = b.id();
    let r1 = b.id();
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::AccessChain,
        &[ptr_sb_v4f32, p_r0, v_rays, c_u32_0, gid_x, c_u32_0],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Load, &[ty_v4f32, r0, p_r0]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::AccessChain,
        &[ptr_sb_v4f32, p_r1, v_rays, c_u32_0, gid_x, c_u32_1],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Load, &[ty_v4f32, r1, p_r1]);

    let ox = b.id();
    let oy = b.id();
    let oz = b.id();
    let t_min = b.id();
    let dx = b.id();
    let dy = b.id();
    let dz = b.id();
    let t_max = b.id();
    let orig = b.id();
    let dir = b.id();
    for (dst, src, idx) in [
        (ox, r0, 0),
        (oy, r0, 1),
        (oz, r0, 2),
        (t_min, r0, 3),
        (dx, r1, 0),
        (dy, r1, 1),
        (dz, r1, 2),
        (t_max, r1, 3),
    ] {
        SpvBuilder::push_inst(&mut b.func_code, Op::CompositeExtract, &[ty_f32, dst, src, idx]);
    }
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::CompositeConstruct,
        &[ty_v3f32, orig, ox, oy, oz],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::CompositeConstruct,
        &[ty_v3f32, dir, dx, dy, dz],
    );

    let nan_r0 = b.id();
    let inf_r0 = b.id();
    let bad_r0 = b.id();
    let any_bad_r0 = b.id();
    let nan_r1 = b.id();
    let inf_r1 = b.id();
    let bad_r1 = b.id();
    let any_bad_r1 = b.id();
    let any_bad = b.id();
    let all_finite = b.id();
    let tmin_ok = b.id();
    let trange_ok = b.id();
    let dir_sq = b.id();
    let dir_ok = b.id();
    let v_a = b.id();
    let v_b = b.id();
    let ray_valid = b.id();

    SpvBuilder::push_inst(&mut b.func_code, Op::IsNan, &[ty_v4bool, nan_r0, r0]);
    SpvBuilder::push_inst(&mut b.func_code, Op::IsInf, &[ty_v4bool, inf_r0, r0]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalOr, &[ty_v4bool, bad_r0, nan_r0, inf_r0]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Any, &[ty_bool, any_bad_r0, bad_r0]);
    SpvBuilder::push_inst(&mut b.func_code, Op::IsNan, &[ty_v4bool, nan_r1, r1]);
    SpvBuilder::push_inst(&mut b.func_code, Op::IsInf, &[ty_v4bool, inf_r1, r1]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalOr, &[ty_v4bool, bad_r1, nan_r1, inf_r1]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Any, &[ty_bool, any_bad_r1, bad_r1]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalOr, &[ty_bool, any_bad, any_bad_r0, any_bad_r1]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalNot, &[ty_bool, all_finite, any_bad]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::FOrdGreaterThanEqual,
        &[ty_bool, tmin_ok, t_min, c_f32_0],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::FOrdGreaterThanEqual,
        &[ty_bool, trange_ok, t_max, t_min],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Dot, &[ty_f32, dir_sq, dir, dir]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::FOrdGreaterThan,
        &[ty_bool, dir_ok, dir_sq, c_f32_0],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalAnd, &[ty_bool, v_a, all_finite, tmin_ok]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalAnd, &[ty_bool, v_b, trange_ok, dir_ok]);
    SpvBuilder::push_inst(&mut b.func_code, Op::LogicalAnd, &[ty_bool, ray_valid, v_a, v_b]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::SelectionMerge,
        &[lbl_merge_valid, SelectionControl::NONE.bits()],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::BranchConditional,
        &[ray_valid, lbl_trace, lbl_miss_invalid],
    );

    // Valid ray traversal branch.
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_trace]);
    let accel_val = b.id();
    SpvBuilder::push_inst(&mut b.func_code, Op::Load, &[ty_accel, accel_val, v_accel]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::RayQueryInitializeKHR,
        &[v_rq, accel_val, c_u32_flags, c_u32_mask, orig, t_min, dir, t_max],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_loop]);

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_loop]);
    let proceed = b.id();
    SpvBuilder::push_inst(&mut b.func_code, Op::RayQueryProceedKHR, &[ty_bool, proceed, v_rq]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::LoopMerge,
        &[lbl_after_loop, lbl_loop_cont, LoopControl::NONE.bits()],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::BranchConditional,
        &[proceed, lbl_loop_body, lbl_after_loop],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_loop_body]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_loop_cont]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_loop_cont]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_loop]);

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_after_loop]);
    let itype = b.id();
    let is_tri = b.id();
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::RayQueryGetIntersectionTypeKHR,
        &[ty_u32, itype, v_rq, c_u32_committed],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::IEqual, &[ty_bool, is_tri, itype, c_u32_tri]);
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::SelectionMerge,
        &[lbl_exit_hit, SelectionControl::NONE.bits()],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::BranchConditional,
        &[is_tri, lbl_hit, lbl_miss],
    );

    // Hit branch (writes pad0..pad2 = 0).
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_hit]);
    let hit_t = b.id();
    let hit_prim = b.id();
    let hit_bary = b.id();
    let bu = b.id();
    let bv = b.id();
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::RayQueryGetIntersectionTKHR,
        &[ty_f32, hit_t, v_rq, c_u32_committed],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::RayQueryGetIntersectionPrimitiveIndexKHR,
        &[ty_u32, hit_prim, v_rq, c_u32_committed],
    );
    SpvBuilder::push_inst(
        &mut b.func_code,
        Op::RayQueryGetIntersectionBarycentricsKHR,
        &[ty_v2f32, hit_bary, v_rq, c_u32_committed],
    );
    SpvBuilder::push_inst(&mut b.func_code, Op::CompositeExtract, &[ty_f32, bu, hit_bary, 0]);
    SpvBuilder::push_inst(&mut b.func_code, Op::CompositeExtract, &[ty_f32, bv, hit_bary, 1]);
    for (ptr_ty, member, val) in [
        (ptr_sb_u32, c_u32_0, c_u32_1),
        (ptr_sb_u32, c_u32_1, hit_prim),
        (ptr_sb_f32, c_u32_2, hit_t),
        (ptr_sb_f32, c_u32_3, bu),
        (ptr_sb_f32, c_u32_4, bv),
        (ptr_sb_u32, c_u32_5, c_u32_0),
        (ptr_sb_u32, c_u32_6, c_u32_0),
        (ptr_sb_u32, c_u32_7, c_u32_0),
    ] {
        let p = b.id();
        SpvBuilder::push_inst(
            &mut b.func_code,
            Op::AccessChain,
            &[ptr_ty, p, v_hits, c_u32_0, gid_x, member],
        );
        SpvBuilder::push_inst(&mut b.func_code, Op::Store, &[p, val]);
    }
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_exit_hit]);

    // Miss branch after traversal (writes pad0..pad2 = 0).
    let emit_miss_stores = |b: &mut SpvBuilder| {
        for (ptr_ty, member, val) in [
            (ptr_sb_u32, c_u32_0, c_u32_0),
            (ptr_sb_u32, c_u32_1, c_u32_miss),
            (ptr_sb_f32, c_u32_2, c_f32_0),
            (ptr_sb_f32, c_u32_3, c_f32_0),
            (ptr_sb_f32, c_u32_4, c_f32_0),
            (ptr_sb_u32, c_u32_5, c_u32_0),
            (ptr_sb_u32, c_u32_6, c_u32_0),
            (ptr_sb_u32, c_u32_7, c_u32_0),
        ] {
            let p = b.id();
            SpvBuilder::push_inst(
                &mut b.func_code,
                Op::AccessChain,
                &[ptr_ty, p, v_hits, c_u32_0, gid_x, member],
            );
            SpvBuilder::push_inst(&mut b.func_code, Op::Store, &[p, val]);
        }
    };

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_miss]);
    emit_miss_stores(&mut b);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_exit_hit]);

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_exit_hit]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_merge_valid]);

    // Invalid-ray miss branch (skips OpRayQueryInitializeKHR completely).
    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_miss_invalid]);
    emit_miss_stores(&mut b);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_merge_valid]);

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_merge_valid]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Branch, &[lbl_exit]);

    SpvBuilder::push_inst(&mut b.func_code, Op::Label, &[lbl_exit]);
    SpvBuilder::push_inst(&mut b.func_code, Op::Return, &[]);
    SpvBuilder::push_inst(&mut b.func_code, Op::FunctionEnd, &[]);

    let words = b.finish();
    validate_spirv_words(&words, &[&spec.entry_point])?;
    Ok(words)
}

/// Emit a portable WGSL Möller–Trumbore software-BVH compute shader matching
/// [`trace_ray_cpu`] NaN safety, culling, and deterministic tie-breaking.
pub fn emit_wgsl_ray_query(spec: &RayQueryShaderSpec) -> Result<String, GpuError> {
    validate_ray_query_spec(spec)?;
    let cull_back = if spec.flags.contains(RayQueryFlags::CULL_BACK_FACES) {
        "true"
    } else {
        "false"
    };
    let cull_front = if spec.flags.contains(RayQueryFlags::CULL_FRONT_FACES) {
        "true"
    } else {
        "false"
    };
    let first_hit = if spec.flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
        "true"
    } else {
        "false"
    };

    Ok(format!(
        r#"// Generated by slime-gpu ray_query (portable WGSL software-BVH fallback)
struct RayDescGpu {{
    origin_tmin: vec4<f32>,
    dir_tmax: vec4<f32>,
}};

struct TriangleGpu {{
    v0_prim: vec4<f32>,
    v1_pad: vec4<f32>,
    v2_pad: vec4<f32>,
}};

struct RayHitGpu {{
    hit: u32,
    prim_id: u32,
    t: f32,
    bary_u: f32,
    bary_v: f32,
    pad0: u32,
    pad1: u32,
    pad2: u32,
}};

struct Params {{
    ray_count: u32,
    tri_count: u32,
    pad0: u32,
    pad1: u32,
}};

@group(0) @binding(0) var<storage, read> rays: array<RayDescGpu>;
@group(0) @binding(1) var<storage, read> tris: array<TriangleGpu>;
@group(0) @binding(2) var<storage, read_write> hits: array<RayHitGpu>;
@group(0) @binding(3) var<uniform> params: Params;

fn is_finite_f32(x: f32) -> bool {{
    let b = bitcast<u32>(x);
    return (b & 0x7f800000u) != 0x7f800000u;
}}

fn is_finite_v3(v: vec3<f32>) -> bool {{
    return is_finite_f32(v.x) && is_finite_f32(v.y) && is_finite_f32(v.z);
}}

@compute @workgroup_size({wg}, 1, 1)
fn {entry}(@builtin(global_invocation_id) gid: vec3<u32>) {{
    let idx = gid.x;
    if (idx >= params.ray_count) {{
        return;
    }}
    let rd = rays[idx];
    let orig = rd.origin_tmin.xyz;
    let dir = rd.dir_tmax.xyz;
    let t_min = rd.origin_tmin.w;
    let t_max = rd.dir_tmax.w;

    var best = RayHitGpu(0u, 0xffffffffu, 0.0, 0.0, 0.0, 0u, 0u, 0u);
    let valid = is_finite_v3(orig) && is_finite_v3(dir)
        && is_finite_f32(t_min) && is_finite_f32(t_max)
        && t_min >= 0.0 && t_max >= t_min && dot(dir, dir) > 0.0;
    if (!valid) {{
        hits[idx] = best;
        return;
    }}

    let eps = 1e-8;
    var best_t = t_max;
    for (var i = 0u; i < params.tri_count; i = i + 1u) {{
        let tri = tris[i];
        let v0 = tri.v0_prim.xyz;
        let v1 = tri.v1_pad.xyz;
        let v2 = tri.v2_pad.xyz;
        let prim_id = bitcast<u32>(tri.v0_prim.w);
        if (!is_finite_v3(v0) || !is_finite_v3(v1) || !is_finite_v3(v2)) {{
            continue;
        }}
        let e1 = v1 - v0;
        let e2 = v2 - v0;
        let pvec = cross(dir, e2);
        let det = dot(e1, pvec);
        if (!is_finite_f32(det)) {{
            continue;
        }}
        if ({cull_back} && det <= eps) {{
            continue;
        }}
        if ({cull_front} && det >= -eps) {{
            continue;
        }}
        if (abs(det) <= eps) {{
            continue;
        }}
        let inv_det = 1.0 / det;
        let tvec = orig - v0;
        let u = dot(tvec, pvec) * inv_det;
        if (!is_finite_f32(u) || u < 0.0 || u > 1.0) {{
            continue;
        }}
        let qvec = cross(tvec, e1);
        let v = dot(dir, qvec) * inv_det;
        if (!is_finite_f32(v) || v < 0.0 || (u + v) > 1.0) {{
            continue;
        }}
        let t = dot(e2, qvec) * inv_det;
        if (!is_finite_f32(t) || t < t_min || t > best_t) {{
            continue;
        }}
        let better = (best.hit == 0u) || (t < best.t) || (t == best.t && prim_id < best.prim_id);
        if (better) {{
            best = RayHitGpu(1u, prim_id, t, u, v, 0u, 0u, 0u);
            best_t = t;
            if ({first_hit}) {{
                break;
            }}
        }}
    }}
    hits[idx] = best;
}}
"#,
        wg = spec.workgroup_size,
        entry = spec.entry_point,
    ))
}

/// Emit a native Direct3D 12 DXR 1.1 (`RayQuery<...>`) HLSL compute shader (SM 6.5+).
pub fn emit_d3d12_ray_query_hlsl(spec: &RayQueryShaderSpec) -> Result<String, GpuError> {
    validate_ray_query_spec(spec)?;
    let mut flag_parts = Vec::new();
    if spec.flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
        flag_parts.push("RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH");
    }
    if spec.flags.contains(RayQueryFlags::CULL_BACK_FACES) {
        flag_parts.push("RAY_FLAG_CULL_BACK_FACING_TRIANGLES");
    }
    if spec.flags.contains(RayQueryFlags::CULL_FRONT_FACES) {
        flag_parts.push("RAY_FLAG_CULL_FRONT_FACING_TRIANGLES");
    }
    let ray_flags = if flag_parts.is_empty() {
        "RAY_FLAG_NONE".to_string()
    } else {
        flag_parts.join(" | ")
    };

    Ok(format!(
        r#"// Generated by slime-gpu ray_query (D3D12 DXR 1.1 hardware ray query, SM 6.5+)
struct RayDescGpu {{
    float4 origin_tmin;
    float4 dir_tmax;
}};

struct RayHitGpu {{
    uint hit;
    uint prim_id;
    float t;
    float bary_u;
    float bary_v;
    uint instance_id;
    uint pad1;
    uint pad2;
}};

cbuffer Params : register(b0) {{
    uint ray_count;
    uint pad0;
    uint pad1;
    uint pad2;
}};

RaytracingAccelerationStructure accel : register(t0);
StructuredBuffer<RayDescGpu> rays : register(t1);
RWStructuredBuffer<RayHitGpu> hits : register(u0);

[numthreads({wg}, 1, 1)]
void {entry}(uint3 gid : SV_DispatchThreadID) {{
    uint idx = gid.x;
    if (idx >= ray_count) {{
        return;
    }}
    RayDescGpu rd = rays[idx];
    float3 orig = rd.origin_tmin.xyz;
    float3 dir = rd.dir_tmax.xyz;
    float t_min = rd.origin_tmin.w;
    float t_max = rd.dir_tmax.w;

    RayHitGpu res;
    res.hit = 0u;
    res.prim_id = 0xffffffffu;
    res.t = 0.0f;
    res.bary_u = 0.0f;
    res.bary_v = 0.0f;
    res.instance_id = 0xffffffffu;
    res.pad1 = 0u;
    res.pad2 = 0u;

    bool valid = all(isfinite(orig)) && all(isfinite(dir))
        && isfinite(t_min) && isfinite(t_max)
        && (t_min >= 0.0f) && (t_max >= t_min) && (dot(dir, dir) > 0.0f);
    if (!valid) {{
        hits[idx] = res;
        return;
    }}

    RayDesc ray;
    ray.Origin = orig;
    ray.Direction = dir;
    ray.TMin = t_min;
    ray.TMax = t_max;

    RayQuery<{ray_flags}> q;
    q.TraceRayInline(accel, RAY_FLAG_NONE, 0xffu, ray);
    while (q.Proceed()) {{
    }}

    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT && isfinite(q.CommittedRayT())) {{
        float2 bary = q.CommittedTriangleBarycentrics();
        res.hit = 1u;
        res.prim_id = q.CommittedPrimitiveIndex();
        res.t = q.CommittedRayT();
        res.bary_u = bary.x;
        res.bary_v = bary.y;
        res.instance_id = q.CommittedInstanceID();
    }}
    hits[idx] = res;
}}
"#,
        wg = spec.workgroup_size,
        entry = spec.entry_point,
    ))
}

/// Emit a ray-query shader for `target`, failing closed with [`GpuErrorKind::Unsupported`]
/// when a hardware target is requested against a `device` without native `RAY_QUERY` support.
pub fn emit_ray_query_shader(
    spec: &RayQueryShaderSpec,
    target: RayQueryTarget,
    device: Option<&GpuDeviceInfo>,
) -> Result<RayQueryArtifact, GpuError> {
    validate_ray_query_spec(spec)?;
    if let Some(dev) = device {
        let backend_matches = match target {
            RayQueryTarget::MetalMsl => dev.backend == GpuBackendKind::Metal,
            RayQueryTarget::VulkanSpirv => dev.backend == GpuBackendKind::Vulkan,
            RayQueryTarget::D3d12DxrHlsl => dev.backend == GpuBackendKind::D3D12,
            RayQueryTarget::WgslSoftwareBvh => true,
        };
        if matches!(
            target,
            RayQueryTarget::MetalMsl | RayQueryTarget::VulkanSpirv | RayQueryTarget::D3d12DxrHlsl
        ) && (!backend_matches
            || !matches!(ray_query_support(dev), RayQuerySupport::Hardware { .. }))
        {
            return Err(GpuError::with_context(
                GpuErrorKind::Unsupported,
                format!("{} ({})", dev.backend.as_str(), dev.device_name),
                "hardware ray query target unsupported on this device or backend",
            ));
        }
    }
    match target {
        RayQueryTarget::MetalMsl => Ok(RayQueryArtifact {
            target,
            msl: Some(emit_metal_ray_query_msl(spec)?),
            spirv: None,
            hlsl: None,
            wgsl: None,
            fallback: None,
        }),
        RayQueryTarget::VulkanSpirv => Ok(RayQueryArtifact {
            target,
            msl: None,
            spirv: Some(emit_vulkan_ray_query_spirv(spec)?),
            hlsl: None,
            wgsl: None,
            fallback: None,
        }),
        RayQueryTarget::D3d12DxrHlsl => Ok(RayQueryArtifact {
            target,
            msl: None,
            spirv: None,
            hlsl: Some(emit_d3d12_ray_query_hlsl(spec)?),
            wgsl: None,
            fallback: None,
        }),
        RayQueryTarget::WgslSoftwareBvh => Ok(RayQueryArtifact {
            target,
            msl: None,
            spirv: None,
            hlsl: None,
            wgsl: Some(emit_wgsl_ray_query(spec)?),
            fallback: Some(FeatureFallback::SoftwareBvh),
        }),
    }
}
