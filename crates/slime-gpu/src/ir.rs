//! Compiler-ready `GpuModule` IR for Slime's unified CPU/GPU shader pipeline.
//!
//! `slime-mir` lowers validated `@gpu(vertex|fragment|compute)` entry points,
//! shared `@copy` structs, pure `@no_alloc` helper functions, and zero-copy
//! SoA `table<T>` column views into this IR before `slime-gpu` emits Naga IR.

/// Dense index into [`GpuModule::structs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GpuStructId(pub u32);

/// Dense index into [`GpuModule::functions`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GpuFuncId(pub u32);

/// Dense index into [`GpuModule::globals`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GpuGlobalId(pub u32);

/// Dense index into [`GpuModule::constants`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GpuConstId(pub u32);

/// Scalar element types legal in Slime v0.1 `@gpu` shaders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuScalar {
    /// Logical boolean (`bool`; 4 bytes in uniform/storage buffers).
    Bool,
    /// Signed 32-bit integer (`i32`).
    I32,
    /// Unsigned 32-bit integer (`u32`).
    U32,
    /// IEEE-754 binary16 float (`f16`; checked `HALF_FLOAT` feature or `f32` quantized fallback).
    F16,
    /// IEEE-754 binary32 float (`f32`).
    F32,
}

impl GpuScalar {
    /// Short WGSL/Slime scalar name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::F16 => "f16",
            Self::F32 => "f32",
        }
    }

    /// Storage size in bytes for this scalar type.
    pub const fn byte_size(self) -> u32 {
        match self {
            Self::F16 => 2,
            Self::Bool | Self::I32 | Self::U32 | Self::F32 => 4,
        }
    }
}

/// Vector lane count (or matrix column/row count).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum GpuVecSize {
    /// 2 components (`vec2`, `mat2`).
    Bi = 2,
    /// 3 components (`vec3`, `mat3`).
    Tri = 3,
    /// 4 components (`vec4`, `mat4`).
    Quad = 4,
}

impl GpuVecSize {
    /// Numeric component count (2, 3, or 4).
    pub fn count(self) -> u32 {
        self as u32
    }
}

/// Types representable inside Slime's v0.1 `@gpu` shader subset.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GpuType {
    /// Unit / void type (legal only as function return type).
    Unit,
    /// Scalar primitive (`bool`, `i32`, `u32`, `f32`).
    Scalar(GpuScalar),
    /// Vector (`vec2/3/4`, `vec2i/3i/4i`, `vec2u/3u/4u`, bool vectors).
    Vector {
        /// Number of lanes (2, 3, or 4).
        size: GpuVecSize,
        /// Lane scalar type.
        scalar: GpuScalar,
    },
    /// Column-major floating-point matrix (`mat2`, `mat3`, `mat4`, etc.).
    Matrix {
        /// Number of columns.
        cols: GpuVecSize,
        /// Number of rows per column.
        rows: GpuVecSize,
    },
    /// Fixed-length inline array `[T; N]`.
    Array {
        /// Element type.
        elem: Box<GpuType>,
        /// Compile-time element count (must be `>= 1`).
        len: u32,
    },
    /// Unsized runtime array `[T]` (legal only as a `@storage` buffer binding or last field).
    RuntimeArray {
        /// Element type.
        elem: Box<GpuType>,
    },
    /// Named `@copy` struct.
    Struct(GpuStructId),
    /// Sampled texture (legal only as the type of a [`GpuAddressSpace::Handle`] global).
    Texture(GpuTextureKind),
    /// Texture sampler (legal only as the type of a [`GpuAddressSpace::Handle`] global).
    Sampler {
        /// Depth-comparison sampler.
        comparison: bool,
    },
    /// Atomic scalar (`atomic<u32>`, `atomic<i32>`, or checked `atomic<f32>`).
    Atomic(GpuScalar),
}

/// Texel storage format for readable/writable storage textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuStorageFormat {
    /// `r32uint`
    R32Uint,
    /// `r32sint`
    R32Sint,
    /// `r32float`
    R32Float,
    /// `rgba8unorm`
    Rgba8Unorm,
    /// `rgba32float`
    Rgba32Float,
}

/// Shapes of texture a shader can sample or store into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuTextureKind {
    /// `texture_2d<f32>`
    Float2d,
    /// `texture_cube<f32>`
    FloatCube,
    /// `texture_depth_2d`
    Depth2d,
    /// `texture_storage_2d<format, access>`
    Storage2d {
        /// Underlying texel format.
        format: GpuStorageFormat,
        /// Allow shader loads from this storage texture.
        read: bool,
        /// Allow shader stores into this storage texture.
        write: bool,
    },
}

/// How a [`GpuExpr::Sample`] chooses its mip level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuSampleMode {
    /// From screen-space derivatives (fragment stage only). `args = [coord]`.
    Auto,
    /// Explicit level. `args = [coord, level]`.
    Level,
    /// Explicit coordinate gradients. `args = [coord, ddx, ddy]`.
    Gradient,
    /// Depth comparison at level 0, yielding `f32`. `args = [coord, reference]`.
    Compare,
}

impl GpuType {
    /// `bool`.
    pub fn bool() -> Self {
        Self::Scalar(GpuScalar::Bool)
    }
    /// `i32`.
    pub fn i32() -> Self {
        Self::Scalar(GpuScalar::I32)
    }
    /// `u32`.
    pub fn u32() -> Self {
        Self::Scalar(GpuScalar::U32)
    }
    /// `f16`.
    pub fn f16() -> Self {
        Self::Scalar(GpuScalar::F16)
    }
    /// `f32`.
    pub fn f32() -> Self {
        Self::Scalar(GpuScalar::F32)
    }
    /// `atomic<u32>`.
    pub fn atomic_u32() -> Self {
        Self::Atomic(GpuScalar::U32)
    }
    /// `atomic<i32>`.
    pub fn atomic_i32() -> Self {
        Self::Atomic(GpuScalar::I32)
    }
    /// `vec2` (`2 × f32`).
    pub fn vec2() -> Self {
        Self::Vector {
            size: GpuVecSize::Bi,
            scalar: GpuScalar::F32,
        }
    }
    /// `vec3` (`3 × f32`).
    pub fn vec3() -> Self {
        Self::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::F32,
        }
    }
    /// `vec4` (`4 × f32`).
    pub fn vec4() -> Self {
        Self::Vector {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F32,
        }
    }
    /// `vec2i` (`2 × i32`).
    pub fn vec2i() -> Self {
        Self::Vector {
            size: GpuVecSize::Bi,
            scalar: GpuScalar::I32,
        }
    }
    /// `vec3i` (`3 × i32`).
    pub fn vec3i() -> Self {
        Self::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::I32,
        }
    }
    /// `vec4i` (`4 × i32`).
    pub fn vec4i() -> Self {
        Self::Vector {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::I32,
        }
    }
    /// `vec2u` (`2 × u32`).
    pub fn vec2u() -> Self {
        Self::Vector {
            size: GpuVecSize::Bi,
            scalar: GpuScalar::U32,
        }
    }
    /// `vec3u` (`3 × u32`).
    pub fn vec3u() -> Self {
        Self::Vector {
            size: GpuVecSize::Tri,
            scalar: GpuScalar::U32,
        }
    }
    /// `vec4u` (`4 × u32`).
    pub fn vec4u() -> Self {
        Self::Vector {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::U32,
        }
    }
    /// `mat2` (`2 × vec2`).
    pub fn mat2() -> Self {
        Self::Matrix {
            cols: GpuVecSize::Bi,
            rows: GpuVecSize::Bi,
        }
    }
    /// `mat3` (`3 × vec3`).
    pub fn mat3() -> Self {
        Self::Matrix {
            cols: GpuVecSize::Tri,
            rows: GpuVecSize::Tri,
        }
    }
    /// `mat4` (`4 × vec4`).
    pub fn mat4() -> Self {
        Self::Matrix {
            cols: GpuVecSize::Quad,
            rows: GpuVecSize::Quad,
        }
    }
    /// Fixed array `[elem; len]`.
    pub fn array(elem: GpuType, len: u32) -> Self {
        Self::Array {
            elem: Box::new(elem),
            len,
        }
    }
    /// Runtime-sized storage array `[elem]`.
    pub fn runtime_array(elem: GpuType) -> Self {
        Self::RuntimeArray {
            elem: Box::new(elem),
        }
    }
    /// WebGPU vertex attribute format name for tightly packed SoA column uploads, if applicable.
    pub fn vertex_format_name(&self) -> Option<&'static str> {
        match self {
            Self::Scalar(GpuScalar::F32) => Some("float32"),
            Self::Scalar(GpuScalar::I32) => Some("sint32"),
            Self::Scalar(GpuScalar::U32) => Some("uint32"),
            Self::Vector { size, scalar } => match (size, scalar) {
                (GpuVecSize::Bi, GpuScalar::F32) => Some("float32x2"),
                (GpuVecSize::Tri, GpuScalar::F32) => Some("float32x3"),
                (GpuVecSize::Quad, GpuScalar::F32) => Some("float32x4"),
                (GpuVecSize::Bi, GpuScalar::I32) => Some("sint32x2"),
                (GpuVecSize::Tri, GpuScalar::I32) => Some("sint32x3"),
                (GpuVecSize::Quad, GpuScalar::I32) => Some("sint32x4"),
                (GpuVecSize::Bi, GpuScalar::U32) => Some("uint32x2"),
                (GpuVecSize::Tri, GpuScalar::U32) => Some("uint32x3"),
                (GpuVecSize::Quad, GpuScalar::U32) => Some("uint32x4"),
                _ => None,
            },
            _ => None,
        }
    }
}

/// Shader stage built-in variables supported by Slime v0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuBuiltin {
    /// `@builtin(vertex_index)` (`u32`).
    VertexIndex,
    /// `@builtin(instance_index)` (`u32`).
    InstanceIndex,
    /// `@builtin(position)` (`vec4<f32>`).
    Position,
    /// `@builtin(front_facing)` (`bool`).
    FrontFacing,
    /// `@builtin(frag_depth)` (`f32`).
    FragDepth,
    /// `@builtin(global_invocation_id)` (`vec3<u32>`).
    GlobalInvocationId,
    /// `@builtin(local_invocation_id)` (`vec3<u32>`).
    LocalInvocationId,
    /// `@builtin(local_invocation_index)` (`u32`).
    LocalInvocationIndex,
    /// `@builtin(workgroup_id)` (`vec3<u32>`).
    WorkgroupId,
    /// `@builtin(num_workgroups)` (`vec3<u32>`).
    NumWorkgroups,
    /// `@builtin(subgroup_size)` (`u32`, requires `SUBGROUPS`).
    SubgroupSize,
    /// `@builtin(subgroup_invocation_id)` (`u32`, requires `SUBGROUPS`).
    SubgroupInvocationId,
    /// `@builtin(subgroup_id)` (`u32`, requires `SUBGROUPS`).
    SubgroupId,
    /// `@builtin(num_subgroups)` (`u32`, requires `SUBGROUPS`).
    NumSubgroups,
}

/// Interface annotation on a shader struct field, parameter, or return value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuIoBinding {
    /// Inter-stage or vertex/fragment `@location(n)`.
    Location(u32),
    /// Inter-stage `@location(n) @interpolate(flat)` (disables perspective interpolation).
    FlatLocation(u32),
    /// Built-in stage semantic `@builtin(...)`.
    Builtin(GpuBuiltin),
}

/// Single field inside a [`GpuStructDef`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuStructField {
    /// Field identifier.
    pub name: String,
    /// Field type.
    pub ty: GpuType,
    /// Optional stage IO annotation (`@location` or `@builtin`).
    pub binding: Option<GpuIoBinding>,
}

/// Shared CPU/GPU `@copy` struct definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuStructDef {
    /// Struct name.
    pub name: String,
    /// Ordered field declarations.
    pub fields: Vec<GpuStructField>,
    /// Whether the source Slime struct is `@copy` (required for GPU structs).
    pub is_copy: bool,
}

/// Compile-time constant value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GpuLiteral {
    /// Boolean literal.
    Bool(bool),
    /// Signed 32-bit integer literal.
    I32(i32),
    /// Unsigned 32-bit integer literal.
    U32(u32),
    /// Single-precision float literal.
    F32(f32),
    /// IEEE-754 binary16 literal stored as raw bits.
    F16(u16),
}

/// Module-level constant declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuConst {
    /// Constant name.
    pub name: String,
    /// Constant scalar type.
    pub value: GpuLiteral,
}

/// Source byte span recorded on GPU IR nodes for precise diagnostic locations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuSpan {
    /// Source file index matching `slime_diagnostics::FileId::0`.
    pub file: u32,
    /// Inclusive UTF-8 start byte offset.
    pub start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub end: u32,
}

/// Compute-stage execution and memory synchronization barrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuBarrier {
    /// Synchronizes workgroup invocations and workgroup shared memory (`workgroupBarrier()`).
    WorkGroup,
    /// Synchronizes workgroup invocations and storage buffer memory (`storageBarrier()`).
    Storage,
    /// Synchronizes both workgroup shared memory and storage buffer memory.
    All,
    /// Synchronizes invocations within the current subgroup (`SUBGROUPS`).
    Subgroup,
}

/// Atomic read-modify-write operation on an [`GpuType::Atomic`] place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuAtomicOp {
    /// Atomic load.
    Load,
    /// Atomic store.
    Store,
    /// Atomic addition returning previous value.
    Add,
    /// Atomic subtraction returning previous value.
    Sub,
    /// Atomic bitwise AND returning previous value.
    And,
    /// Atomic bitwise OR returning previous value.
    Or,
    /// Atomic bitwise XOR returning previous value.
    Xor,
    /// Atomic minimum returning previous value.
    Min,
    /// Atomic maximum returning previous value.
    Max,
    /// Atomic unconditional exchange returning previous value.
    Exchange,
    /// Atomic compare-and-exchange returning previous value.
    CompareExchange,
}

/// Subgroup collective reduction/scan operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuSubgroupOp {
    /// Logical all lanes true.
    All,
    /// Logical any lane true.
    Any,
    /// Arithmetic sum.
    Add,
    /// Arithmetic product.
    Mul,
    /// Minimum.
    Min,
    /// Maximum.
    Max,
    /// Bitwise AND.
    And,
    /// Bitwise OR.
    Or,
    /// Bitwise XOR.
    Xor,
}

/// Subgroup collective mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuCollectiveOp {
    /// Full-subgroup reduction.
    Reduce,
    /// Inclusive prefix scan across subgroup lanes.
    InclusiveScan,
    /// Exclusive prefix scan across subgroup lanes.
    ExclusiveScan,
}

/// Subgroup gather/shuffle mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuShuffleMode {
    /// Broadcast from lowest active lane.
    BroadcastFirst,
    /// Broadcast from uniform lane index.
    Broadcast,
    /// Shuffle from arbitrary lane index.
    Shuffle,
    /// Shuffle from `lane + delta`.
    ShuffleDown,
    /// Shuffle from `lane - delta`.
    ShuffleUp,
    /// Shuffle from `lane ^ mask`.
    ShuffleXor,
}

/// Resource buffer address space for `@uniform`, `@storage`, handle, or `@workgroup_var` bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuAddressSpace {
    /// Read-only `@uniform` buffer (`std140` layout rules).
    Uniform,
    /// Read-only `@storage(read)` buffer (`std430` layout rules).
    StorageRead,
    /// Read-write `@storage(read_write)` buffer (`std430` layout rules).
    StorageReadWrite,
    /// Texture or sampler handle.
    Handle,
    /// Compute workgroup shared variable (`@workgroup_var`, `group`/`binding` ignored).
    WorkGroup,
}

/// Module-level resource binding (`@uniform` or `@storage` SoA column view).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuGlobalVar {
    /// Resource identifier inside the shader module.
    pub name: String,
    /// Bind group index (`@group(n)`).
    pub group: u32,
    /// Binding slot index (`@binding(n)`).
    pub binding: u32,
    /// Buffer address space (`Uniform`, `StorageRead`, or `StorageReadWrite`).
    pub space: GpuAddressSpace,
    /// Buffer element/struct type (`RuntimeArray` allowed only for storage).
    pub ty: GpuType,
    /// Optional originating Slime `table<T>` name for SoA upload manifests.
    pub source_table: Option<String>,
    /// Optional originating column field name inside `source_table`.
    pub source_column: Option<String>,
}

/// Optional metadata declaring a zero-copy vertex-buffer SoA column input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuSoaVertexColumn {
    /// Originating Slime `table<T>` name (e.g. `"particles"`).
    pub table_name: String,
    /// Field/column name (e.g. `"pos"`, `"vel"`, `"color"`).
    pub column_name: String,
    /// Element type stored densely in the CPU column.
    pub elem_ty: GpuType,
    /// Vertex attribute `@location(n)` bound by the vertex shader, if read.
    pub vertex_location: Option<u32>,
    /// Which entry point parameter struct/name consumes this column (for pruning reports).
    pub referenced: bool,
}

/// Shader entry-point stage annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuStage {
    /// `@gpu(vertex)`
    Vertex,
    /// `@gpu(fragment)`
    Fragment,
    /// `@gpu(compute)`
    Compute,
}

/// Function parameter definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuParam {
    /// A helper parameter borrowed from function-local storage.
    pub mutable: bool,
    /// Parameter name.
    pub name: String,
    /// Parameter type.
    pub ty: GpuType,
    /// Stage IO annotation for entry-point parameters.
    pub binding: Option<GpuIoBinding>,
}

/// Function return signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuReturn {
    /// Return type (`GpuType::Unit` for void).
    pub ty: GpuType,
    /// Stage IO annotation for entry-point returns (e.g. `@location(0) vec4`).
    pub binding: Option<GpuIoBinding>,
}

/// Unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuUnaryOp {
    /// Arithmetic negation (`-x`).
    Neg,
    /// Logical negation (`!x`).
    Not,
    /// Bitwise complement (`~x`).
    BitNot,
}

/// Binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuBinaryOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*` (scalar, vector, matrix×vector, matrix×matrix, scalar×vector)
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `&`
    BitAnd,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
}

/// Built-in GPU math intrinsic functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuMathFn {
    /// `min(a, b)`
    Min,
    /// `max(a, b)`
    Max,
    /// `clamp(x, low, high)`
    Clamp,
    /// `dot(a, b)`
    Dot,
    /// `cross(a, b)`
    Cross,
    /// `length(v)` / `v.len()`
    Length,
    /// `v.len_sq()` (lowered directly to `dot(v, v)`)
    LengthSq,
    /// `normalize(v)`
    Normalize,
    /// `mix(a, b, t)` / `lerp(a, b, t)`
    Mix,
    /// `smoothstep(edge0, edge1, x)`
    Smoothstep,
    /// `step(edge, x)`
    Step,
    /// `sin(x)`
    Sin,
    /// `cos(x)`
    Cos,
    /// `tan(x)`
    Tan,
    /// `atan(x)`
    Atan,
    /// `atan2(y, x)`
    Atan2,
    /// `distance(a, b)`
    Distance,
    /// `hypot(x, y)`
    Hypot,
    /// `pow(x, y)`
    Pow,
    /// `exp(x)`
    Exp,
    /// `exp2(x)`
    Exp2,
    /// `log(x)`
    Log,
    /// `log2(x)`
    Log2,
    /// `asin(x)`
    Asin,
    /// `acos(x)`
    Acos,
    /// `sqrt(x)`
    Sqrt,
    /// `abs(x)`
    Abs,
    /// `floor(x)`
    Floor,
    /// `ceil(x)`
    Ceil,
    /// `round(x)`
    Round,
    /// Division rounded to nearest, ties to even.
    DivRn,
    /// `fract(x)`
    Fract,
    /// `sign(x)`
    Sign,
    /// `reflect(incident, normal)`
    Reflect,
    /// `refract(incident, normal, eta)`
    Refract,
    /// `inverseSqrt(x)`
    InverseSqrt,
    /// `dpdx(x)` (fragment stage only)
    Dpdx,
    /// `dpdy(x)` (fragment stage only)
    Dpdy,
    /// `fwidth(x)` (fragment stage only)
    Fwidth,
    /// `fma(a, b, c)` (componentwise fused multiply-add).
    Fma,
    /// `countOneBits(x)` (integer population count).
    CountOnes,
    /// `countLeadingZeros(x)` (leading zero bits).
    LeadingZeros,
    /// `countTrailingZeros(x)` (trailing zero bits).
    TrailingZeros,
}

/// Pure GPU expression tree node.
#[derive(Clone, Debug, PartialEq)]
pub enum GpuExpr {
    /// Optional source location for a derivative or sampling operation. Transparent
    /// to evaluation and emission, including when the expression is moved or cloned.
    Located {
        /// Span of this operation, excluding any enclosing expression.
        span: GpuSpan,
        /// Operation at this location.
        expr: Box<GpuExpr>,
    },
    /// Constant literal.
    Literal(GpuLiteral),
    /// Reference to function parameter at index `param_idx`.
    Param(u32),
    /// Reference to local variable declared with `id`.
    Local(u32),
    /// Reference to module-level `@uniform` / `@storage` global variable.
    Global(GpuGlobalId),
    /// Reference to module-level constant.
    Const(GpuConstId),
    /// Vector constructor `vecN(args...)` (single scalar splat or component/sub-vector concat).
    VectorCompose {
        /// Output vector lane count.
        size: GpuVecSize,
        /// Output lane scalar type.
        scalar: GpuScalar,
        /// Arguments (1 scalar for splat, or elements summing to `size`).
        args: Vec<GpuExpr>,
    },
    /// Column-major matrix constructor from column vectors.
    MatrixCompose {
        /// Number of columns.
        cols: GpuVecSize,
        /// Number of rows per column.
        rows: GpuVecSize,
        /// Column vector expressions (length == `cols`).
        columns: Vec<GpuExpr>,
    },
    /// Fixed-length array literal `[a, b, ...]`.
    ArrayCompose {
        /// Element type.
        elem: GpuType,
        /// Element expressions.
        args: Vec<GpuExpr>,
    },
    /// Struct constructor `S { ... }` with fields in declaration order.
    StructCompose {
        /// Target struct id.
        struct_id: GpuStructId,
        /// Field expressions in declaration order.
        args: Vec<GpuExpr>,
    },
    /// Struct field access (`base.field`).
    Field {
        /// Base struct expression.
        base: Box<GpuExpr>,
        /// Zero-based field index.
        index: u32,
    },
    /// Vector swizzle (`v.x`, `c.rgb`, `p.yx`). Components use indices `0..=3`.
    Swizzle {
        /// Base vector expression.
        base: Box<GpuExpr>,
        /// Lane indices (`1..=4` components, each `0..=3`).
        components: Vec<u8>,
    },
    /// Array/vector/matrix dynamic or static indexing (`a[i]`).
    Index {
        /// Base array/vector/matrix/storage expression.
        base: Box<GpuExpr>,
        /// Index expression (`u32` or `i32`).
        index: Box<GpuExpr>,
    },
    /// Unary operator.
    Unary {
        /// Operator kind.
        op: GpuUnaryOp,
        /// Operand expression.
        expr: Box<GpuExpr>,
    },
    /// Binary operator.
    Binary {
        /// Operator kind.
        op: GpuBinaryOp,
        /// Left operand.
        lhs: Box<GpuExpr>,
        /// Right operand.
        rhs: Box<GpuExpr>,
    },
    /// Built-in math intrinsic invocation.
    Math {
        /// Intrinsic function.
        func: GpuMathFn,
        /// Arguments.
        args: Vec<GpuExpr>,
    },
    /// A value-producing conditional that evaluates only its selected branch.
    IfElse {
        /// Checked result type, available before branch-local statements are lowered.
        ty: GpuType,
        /// Boolean condition.
        cond: Box<GpuExpr>,
        /// Statements before the then value.
        then_body: Vec<GpuStmt>,
        /// Value from the then branch.
        then_value: Box<GpuExpr>,
        /// Statements before the else value.
        else_body: Vec<GpuStmt>,
        /// Value from the else branch.
        else_value: Box<GpuExpr>,
    },
    /// Texture sample.
    Sample {
        /// Texture handle from a binding or shader helper parameter.
        texture: Box<GpuExpr>,
        /// Sampler handle from a binding or shader helper parameter.
        sampler: Box<GpuExpr>,
        /// Level selection; decides what `args` holds.
        mode: GpuSampleMode,
        /// Coordinate, then level, depth reference, or gradient pair.
        args: Vec<GpuExpr>,
    },
    /// Read a texel without filtering at an integer coordinate and mip level.
    Load {
        /// Texture handle.
        texture: Box<GpuExpr>,
        /// Integer texture coordinate.
        coord: Box<GpuExpr>,
        /// Integer mip level.
        level: Box<GpuExpr>,
    },
    /// Call to a pure helper [`GpuFunction`] in the same module.
    Call {
        /// Callee function id.
        func: GpuFuncId,
        /// Positional argument expressions.
        args: Vec<GpuExpr>,
    },
    /// Explicit scalar (or component-wise vector) conversion cast.
    Cast {
        /// Source expression.
        expr: Box<GpuExpr>,
        /// Target scalar type.
        to: GpuScalar,
    },
    /// Bit-preserving reinterpretation (`bitcast<T>(expr)`) between 32-bit scalars/vectors.
    Bitcast {
        /// Source expression.
        expr: Box<GpuExpr>,
        /// Target scalar type.
        to: GpuScalar,
    },
    /// Branchless value selection (`select(else_val, then_val, cond)`).
    Select {
        /// Boolean condition.
        cond: Box<GpuExpr>,
        /// Value when `cond` is true.
        then_val: Box<GpuExpr>,
        /// Value when `cond` is false.
        else_val: Box<GpuExpr>,
    },
    /// Compute synchronization barrier; valid only as `GpuStmt::Expr(GpuExpr::Barrier(_))`.
    Barrier(GpuBarrier),
}

/// Assignment projection step on a [`GpuPlace`].
#[derive(Clone, Debug, PartialEq)]
pub enum GpuPlaceProj {
    /// Struct field index.
    Field(u32),
    /// Dynamic/static index into array, vector, matrix, or storage slice.
    Index(GpuExpr),
}

/// Root storage for an assignment target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuPlaceRoot {
    /// A mutable pointer parameter of a GPU helper.
    Param(u32),
    /// Mutable local variable declared in the current function.
    Local(u32),
    /// Writable `@storage(read_write)` buffer global.
    Global(GpuGlobalId),
}

/// Assignable l-value path (e.g. `pos[i]`, `acc.x`, `buf.items[k]`).
#[derive(Clone, Debug, PartialEq)]
pub struct GpuPlace {
    /// Root local or storage global.
    pub root: GpuPlaceRoot,
    /// Ordered field/index projections.
    pub projections: Vec<GpuPlaceProj>,
}

impl GpuPlace {
    /// Direct local variable target.
    pub fn local(id: u32) -> Self {
        Self {
            root: GpuPlaceRoot::Local(id),
            projections: Vec::new(),
        }
    }
    /// Direct storage global target.
    pub fn global(id: GpuGlobalId) -> Self {
        Self {
            root: GpuPlaceRoot::Global(id),
            projections: Vec::new(),
        }
    }
    /// Append an index projection (`place[idx]`).
    pub fn index(mut self, idx: GpuExpr) -> Self {
        self.projections.push(GpuPlaceProj::Index(idx));
        self
    }
    /// Append a field projection (`place.field_idx`).
    pub fn field(mut self, field_idx: u32) -> Self {
        self.projections.push(GpuPlaceProj::Field(field_idx));
        self
    }
}

/// Structured control-flow statement inside a [`GpuFunction`].
#[derive(Clone, Debug, PartialEq)]
pub enum GpuStmt {
    /// Local binding (`let [mut] name: ty = init`).
    Let {
        /// Function-local unique binding id.
        id: u32,
        /// Variable name for readable generated shader output.
        name: String,
        /// Declared type.
        ty: GpuType,
        /// Initializer expression.
        init: GpuExpr,
        /// Whether this local can be reassigned.
        mutable: bool,
    },
    /// Assignment (`target = value`).
    Assign {
        /// Assignable destination place.
        target: GpuPlace,
        /// Right-hand-side value expression.
        value: GpuExpr,
    },
    /// Conditional branch.
    If {
        /// Boolean condition.
        cond: GpuExpr,
        /// Statements executed when `cond` is true.
        then_body: Vec<GpuStmt>,
        /// Statements executed when `cond` is false.
        else_body: Vec<GpuStmt>,
    },
    /// Structured loop (`loop { body } continuing { continuing }`).
    Loop {
        /// Main loop body.
        body: Vec<GpuStmt>,
        /// Continuing statements executed on `continue` and end of iteration.
        continuing: Vec<GpuStmt>,
    },
    /// C-style counted loop lowered cleanly to Naga `Loop`.
    For {
        /// Optional initializer statement (typically `Let`).
        init: Option<Box<GpuStmt>>,
        /// Loop entry/continuation boolean condition.
        cond: GpuExpr,
        /// Optional per-iteration step statement (typically `Assign`).
        step: Option<Box<GpuStmt>>,
        /// Loop body statements.
        body: Vec<GpuStmt>,
    },
    /// Exit innermost loop.
    Break,
    /// Jump to innermost loop's continuing block.
    Continue,
    /// Discard the current fragment.
    Discard,
    /// Return from the current function.
    Return(Option<GpuExpr>),
    /// Compute synchronization barrier with optional source call-site span.
    Barrier {
        /// Barrier synchronization scope.
        barrier: GpuBarrier,
        /// Optional source span of the `Gpu.*_barrier()` call.
        span: Option<GpuSpan>,
    },
    /// Side-effect/discarded expression (e.g. void helper call).
    Expr(GpuExpr),
    /// Atomic operation on a [`GpuType::Atomic`] place in storage or workgroup memory.
    Atomic {
        /// Target atomic element place.
        target: GpuPlace,
        /// Atomic operation kind.
        op: GpuAtomicOp,
        /// Value operand (unused for `Load`).
        value: GpuExpr,
        /// Expected comparison operand for `CompareExchange`.
        compare: Option<GpuExpr>,
        /// Optional mutable local receiving the previous atomic value.
        result_local: Option<u32>,
    },
    /// Write a texel into a writable storage texture (`textureStore`).
    TextureStore {
        /// Storage texture global expression.
        texture: GpuExpr,
        /// Integer 2D coordinate (`vec2<i32>` or `vec2<u32>`).
        coord: GpuExpr,
        /// Texel value (`vec4<f32|i32|u32>`).
        value: GpuExpr,
    },
    /// Subgroup ballot storing `vec4<u32>` mask into `result_local`.
    SubgroupBallot {
        /// Optional boolean predicate (all active lanes if `None`).
        predicate: Option<GpuExpr>,
        /// Mutable `vec4<u32>` local receiving ballot bits.
        result_local: u32,
    },
    /// Subgroup collective reduction or prefix scan storing result into `result_local`.
    SubgroupCollective {
        /// Reduction/scan operator.
        op: GpuSubgroupOp,
        /// Reduce, inclusive scan, or exclusive scan.
        collective: GpuCollectiveOp,
        /// Per-lane input value.
        value: GpuExpr,
        /// Mutable local receiving the result.
        result_local: u32,
    },
    /// Subgroup broadcast/shuffle storing result into `result_local`.
    SubgroupShuffle {
        /// Gather/shuffle mode.
        mode: GpuShuffleMode,
        /// Per-lane source value.
        value: GpuExpr,
        /// Lane index, delta, or XOR mask (unused for `BroadcastFirst`).
        lane_or_mask: Option<GpuExpr>,
        /// Mutable local receiving the gathered value.
        result_local: u32,
    },
    /// Hardware matrix-unit multiply-accumulate `dst = a * b + c` over `m x n x k` tile
    /// (lowers to native `simdgroup_matrix` / cooperative matrix when enabled, or tiled `f32` fallback).
    MatrixUnitMulAdd {
        /// Destination storage/workgroup matrix slice.
        dst: GpuPlace,
        /// Left operand matrix slice (`m x k`).
        a: GpuPlace,
        /// Right operand matrix slice (`k x n`).
        b: GpuPlace,
        /// Accumulator operand matrix slice (`m x n`).
        c: GpuPlace,
        /// Tile rows.
        m: u32,
        /// Tile columns.
        n: u32,
        /// Inner reduction dimension.
        k: u32,
    },
}

impl GpuStmt {
    /// Emit a compute synchronization barrier statement.
    pub fn barrier(barrier: GpuBarrier) -> Self {
        Self::Barrier { barrier, span: None }
    }

    /// Emit a compute synchronization barrier statement carrying its source span.
    pub fn barrier_at(barrier: GpuBarrier, span: GpuSpan) -> Self {
        Self::Barrier {
            barrier,
            span: Some(span),
        }
    }
}

/// Pure GPU helper function or `@gpu(vertex|fragment|compute)` entry point.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuFunction {
    /// Function identifier.
    pub name: String,
    /// Parameters in declaration order.
    pub params: Vec<GpuParam>,
    /// Return type and optional entry-point IO binding.
    pub ret: GpuReturn,
    /// Entry-point stage (`None` for shared pure helpers).
    pub stage: Option<GpuStage>,
    /// Required when `stage == Some(GpuStage::Compute)`.
    pub workgroup_size: Option<[u32; 3]>,
    /// Structured body statements.
    pub body: Vec<GpuStmt>,
}

/// Resource names link a pointwise compute entry to manifest slots, even after binding overrides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointwiseDispatch {
    /// Number of lanes in each one-dimensional workgroup.
    pub width: u32,
    /// Storage or uniform names in CPU argument order.
    pub inputs: Vec<String>,
    /// Writable output storage binding.
    pub output: String,
    /// Uniform binding for the logical element count.
    pub count: String,
}

/// Complete self-contained GPU shader module ready for layout, validation, and Naga lowering.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuModule {
    /// Logical module name (used for diagnostics and manifest labeling).
    pub name: String,
    /// Declared `@copy` struct definitions.
    pub structs: Vec<GpuStructDef>,
    /// Declared scalar constants.
    pub constants: Vec<GpuConst>,
    /// Module-level `@uniform` / `@storage` bindings.
    pub globals: Vec<GpuGlobalVar>,
    /// Pure helpers and `@gpu(vertex|fragment|compute)` entry points.
    pub functions: Vec<GpuFunction>,
    /// Generated element-wise dispatches keyed by function index.
    pub pointwise: std::collections::BTreeMap<u32, PointwiseDispatch>,
    /// Optional explicit SoA vertex-buffer column metadata for `slime inspect draw`.
    pub soa_vertex_columns: Vec<GpuSoaVertexColumn>,
    /// Optional source spans keyed by `GpuStructId.0` (preserves multi-file `FileId`).
    pub struct_spans: std::collections::BTreeMap<u32, GpuSpan>,
    /// Optional source spans keyed by `GpuGlobalId.0`.
    pub global_spans: std::collections::BTreeMap<u32, GpuSpan>,
    /// Optional source spans keyed by `GpuFuncId.0`.
    pub func_spans: std::collections::BTreeMap<u32, GpuSpan>,
    /// Optional `@storage(read|read_write)` address space for helper parameters,
    /// keyed by `(func_id.0, param_idx)`.
    pub storage_params: std::collections::BTreeMap<(u32, u32), GpuAddressSpace>,
    /// Optional `@binding(group, slot)` override flag for diagnostics and manifests.
    pub binding_overrides: std::collections::BTreeMap<u32, (u32, u32)>,
    /// Explicit modern GPU features required by this module (unioned with inferred IR features).
    pub required_features: crate::capabilities::GpuFeatureFlags,
    /// Optional `@within(ulps)` precision/tolerance contracts checked by `validate_precision_flow`.
    pub precision: crate::exact::PrecisionAnnotations,
}

impl GpuModule {
    /// Create a new empty `GpuModule`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Add a struct definition and return its [`GpuStructId`].
    pub fn add_struct(&mut self, def: GpuStructDef) -> GpuStructId {
        let id = GpuStructId(self.structs.len() as u32);
        self.structs.push(def);
        id
    }

    /// Add a scalar constant and return its [`GpuConstId`].
    pub fn add_const(&mut self, name: impl Into<String>, value: GpuLiteral) -> GpuConstId {
        let id = GpuConstId(self.constants.len() as u32);
        self.constants.push(GpuConst {
            name: name.into(),
            value,
        });
        id
    }

    /// Add a `@uniform` or `@storage` global resource binding and return its [`GpuGlobalId`].
    pub fn add_global(&mut self, var: GpuGlobalVar) -> GpuGlobalId {
        let id = GpuGlobalId(self.globals.len() as u32);
        self.globals.push(var);
        id
    }

    /// Add a compute `@workgroup_var` shared variable and return its [`GpuGlobalId`].
    pub fn add_workgroup_var(&mut self, name: impl Into<String>, ty: GpuType) -> GpuGlobalId {
        self.add_global(GpuGlobalVar {
            name: name.into(),
            group: 0,
            binding: 0,
            space: GpuAddressSpace::WorkGroup,
            ty,
            source_table: None,
            source_column: None,
        })
    }

    /// Add a pure helper or shader entry-point function and return its [`GpuFuncId`].
    pub fn add_function(&mut self, func: GpuFunction) -> GpuFuncId {
        let id = GpuFuncId(self.functions.len() as u32);
        self.functions.push(func);
        id
    }

    /// Register a zero-copy SoA vertex column descriptor for manifest & pruning reports.
    pub fn add_soa_vertex_column(&mut self, col: GpuSoaVertexColumn) {
        self.soa_vertex_columns.push(col);
    }

    /// Record the originating source span (including `FileId`) for a struct definition.
    pub fn set_struct_span(&mut self, id: GpuStructId, span: GpuSpan) {
        self.struct_spans.insert(id.0, span);
    }

    /// Record the originating source span (including `FileId`) for a global binding.
    pub fn set_global_span(&mut self, id: GpuGlobalId, span: GpuSpan) {
        self.global_spans.insert(id.0, span);
    }

    /// Record the originating source span (including `FileId`) for a function or entry point.
    pub fn set_func_span(&mut self, id: GpuFuncId, span: GpuSpan) {
        self.func_spans.insert(id.0, span);
    }

    /// Look up the source span recorded for a struct definition, if any.
    pub fn struct_span(&self, id: GpuStructId) -> Option<GpuSpan> {
        self.struct_spans.get(&id.0).copied()
    }

    /// Look up the source span recorded for a global binding, if any.
    pub fn global_span(&self, id: GpuGlobalId) -> Option<GpuSpan> {
        self.global_spans.get(&id.0).copied()
    }

    /// Look up the source span recorded for a function or entry point, if any.
    pub fn func_span(&self, id: GpuFuncId) -> Option<GpuSpan> {
        self.func_spans.get(&id.0).copied()
    }

    /// Mark helper parameter `(func, param_idx)` as a `@storage(read|read_write)` buffer pass-through.
    pub fn set_storage_param(&mut self, func: GpuFuncId, param_idx: u32, space: GpuAddressSpace) {
        self.storage_params.insert((func.0, param_idx), space);
    }

    /// Look up the `@storage` address space of helper parameter `(func, param_idx)`, if any.
    pub fn storage_param_space(&self, func: GpuFuncId, param_idx: u32) -> Option<GpuAddressSpace> {
        self.storage_params.get(&(func.0, param_idx)).copied()
    }

    /// Explicitly override `@group(group) @binding(slot)` on a global resource binding.
    pub fn set_global_binding(&mut self, id: GpuGlobalId, group: u32, binding: u32) {
        if let Some(g) = self.globals.get_mut(id.0 as usize) {
            g.group = group;
            g.binding = binding;
        }
        self.binding_overrides.insert(id.0, (group, binding));
    }
}
