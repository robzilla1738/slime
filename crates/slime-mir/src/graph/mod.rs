//! Typed compute graph IR, static safety validation, and legal device selection.
//!
//! Lowers explicit Slime pipeline composition (`map`, `zip`, `filter`, `prefix_scan`,
//! `reduce`, `scatter`, and `render_consumer`) into a versioned DAG over typed
//! buffers. Every node declares its shape, layout, access, numeric policy, ordering,
//! traps, purity, and lifetime.
//!
//! Validation always runs *before* device selection so hidden effects (including
//! effects inside callbacks from other packages) fail immediately with precise
//! source spans regardless of available hardware.


use std::collections::{BTreeMap, BTreeSet};

use crate::span::Span;
use crate::types::{FuncId, TrapCode, Type};

mod fuse_mir;
pub mod placement;
mod plan;
mod plan_memory;
mod validate;
pub use fuse_mir::synthesize_fused_mir;
pub use plan::{
    callback_may_trap, plan_execution, DeviceShard, DirectRenderBinding, ExecutionLimits,
    ExecutionPlan, FusionDecision, FusionRejectReason, FusionReport, PlanOptions, PlannedStage,
    ReductionTree, ResidentBufferRole, ScratchAssignment, ScratchPlan, ScratchSlot, ScratchSlotId,
    StageBarrier, StageBarrierKind, StageId, StageKind, StageMember, TilePlan,
};
pub use validate::{select_device, validate_compute_graph};
macro_rules! graph_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

graph_id!(BufferId);
graph_id!(BufferVersion);
graph_id!(StepId);
graph_id!(NodeId);

/// Versioned reference to a typed logical buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufferHandle {
    pub id: BufferId,
    pub version: BufferVersion,
}

impl BufferHandle {
    pub const fn new(id: BufferId, version: u32) -> Self {
        Self {
            id,
            version: BufferVersion(version),
        }
    }
}

/// Logical shape of a buffer or node output.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BufferShape {
    Scalar,
    Dense1D(u64),
    Dense2D { rows: u64, cols: u64 },
    Dynamic1D { max_len: Option<u64> },
    RenderTarget { width: u32, height: u32 },
}

impl BufferShape {
    /// Element count when statically known.
    pub fn element_count(&self) -> Option<u64> {
        match self {
            Self::Scalar => Some(1),
            Self::Dense1D(n) => Some(*n),
            Self::Dense2D { rows, cols } => rows.checked_mul(*cols),
            Self::Dynamic1D { .. } => None,
            Self::RenderTarget { width, height } => {
                u64::from(*width).checked_mul(u64::from(*height))
            }
        }
    }

    /// True if `self` and `other` can flow directly without reshaping.
    pub fn compatible_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dynamic1D { max_len: Some(m) }, Self::Dense1D(n))
            | (Self::Dense1D(n), Self::Dynamic1D { max_len: Some(m) }) => *n <= *m,
            (Self::Dynamic1D { max_len: Some(a) }, Self::Dynamic1D { max_len: Some(b) }) => a == b || *a <= *b,
            (Self::Dynamic1D { .. }, Self::Dense1D(_))
            | (Self::Dense1D(_), Self::Dynamic1D { .. })
            | (Self::Dynamic1D { .. }, Self::Dynamic1D { .. }) => true,
            _ => self == other,
        }
    }
}

/// Physical memory layout assigned to a buffer or node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BufferLayoutKind {
    Packed,
    Std140,
    Std430,
    SoA { fields: Vec<String> },
    Tiled { tile_x: u32, tile_y: u32 },
    StableIndex,
}

impl BufferLayoutKind {
    /// Convert this graph buffer layout into the shared [`crate::layout::StorageLayoutKind`].
    pub const fn to_storage_layout_kind(&self) -> crate::layout::StorageLayoutKind {
        match self {
            Self::Packed => crate::layout::StorageLayoutKind::Row {
                rule: crate::types::LayoutRule::Abi,
            },
            Self::Std140 => crate::layout::StorageLayoutKind::Row {
                rule: crate::types::LayoutRule::Std140,
            },
            Self::Std430 => crate::layout::StorageLayoutKind::Row {
                rule: crate::types::LayoutRule::Std430,
            },
            Self::SoA { .. } => crate::layout::StorageLayoutKind::Column {
                flattened_vecs: false,
            },
            Self::Tiled { tile_x, tile_y } => crate::layout::StorageLayoutKind::Tiled {
                tile_x: *tile_x,
                tile_y: *tile_y,
                rule: crate::types::LayoutRule::Std430,
            },
            Self::StableIndex => crate::layout::StorageLayoutKind::StableIndex,
        }
    }
}

/// Access mode for a node edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BufferAccess {
    Read,
    Write,
    ReadWrite,
}

impl BufferAccess {
    pub const fn is_mutable(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
}

/// Lifetime class of a buffer or node result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BufferLifetime {
    Input,
    Transient,
    Persistent,
    StepState,
    Output,
}

/// Declared access edge linking a node to a versioned buffer (or projected column).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EdgeAccess {
    pub buffer: BufferHandle,
    pub access: BufferAccess,
    /// Optional projected SoA column index. `None` covers the entire buffer.
    pub column: Option<u32>,
    pub span: Span,
}

impl EdgeAccess {
    pub const fn read(buffer: BufferHandle, span: Span) -> Self {
        Self {
            buffer,
            access: BufferAccess::Read,
            column: None,
            span,
        }
    }

    pub const fn write(buffer: BufferHandle, span: Span) -> Self {
        Self {
            buffer,
            access: BufferAccess::Write,
            column: None,
            span,
        }
    }

    pub const fn read_write(buffer: BufferHandle, span: Span) -> Self {
        Self {
            buffer,
            access: BufferAccess::ReadWrite,
            column: None,
            span,
        }
    }

    pub const fn with_column(mut self, column: u32) -> Self {
        self.column = Some(column);
        self
    }

    fn overlaps(&self, other: &Self) -> bool {
        if self.buffer.id != other.buffer.id {
            return false;
        }
        match (self.column, other.column) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }
}

/// Typed scalar/vector uniform or identity constant carried in a graph node.
#[derive(Clone, Debug, PartialEq)]
pub enum BufferValue {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(f32),
    F64(f64),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
}

/// Floating-point reproducibility policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatContract {
    Fast,
    StrictIeee,
    Exact,
}

/// Floating-point rounding mode required by a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RoundingMode {
    DeviceDefault,
    NearestEven,
    NearestAway,
    TowardZero,
}

/// Integer overflow behavior required by a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverflowPolicy {
    CheckedTrap,
    Wrapping,
    Saturating,
}

/// Complete numeric contract attached to every compute graph node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NumericPolicy {
    pub float_contract: FloatContract,
    pub rounding: RoundingMode,
    pub overflow: OverflowPolicy,
    /// Permit software 64-bit emulation (`vec2<u32>`) when hardware lacks native 64-bit ops.
    pub allow_emulated_64: bool,
    /// Require native hardware 64-bit support (refuse emulation).
    pub require_native_64: bool,
}

impl Default for NumericPolicy {
    fn default() -> Self {
        Self {
            float_contract: FloatContract::StrictIeee,
            rounding: RoundingMode::NearestEven,
            overflow: OverflowPolicy::CheckedTrap,
            allow_emulated_64: true,
            require_native_64: false,
        }
    }
}

/// Conflict resolution rule for `GraphOp::Scatter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScatterConflict {
    ErrorOnDuplicate,
    KeepFirst,
    KeepLast,
    Sum,
    Min,
    Max,
}

/// Evaluation and reduction ordering guarantee per node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrderingPolicy {
    Deterministic,
    Elementwise,
    Stable,
    Associative,
    CommutativeAssociative,
    ConflictResolved(ScatterConflict),
    Unordered,
}

/// Trap handling behavior per node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrapMode {
    PropagateExact,
    Clamp,
    Abort,
}

/// Per-node trap contract.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrapPolicy {
    pub mode: TrapMode,
    pub allowed_traps: Vec<TrapCode>,
}

impl Default for TrapPolicy {
    fn default() -> Self {
        Self {
            mode: TrapMode::PropagateExact,
            allowed_traps: vec![
                TrapCode::IntegerOverflow,
                TrapCode::DivideByZero,
                TrapCode::OutOfBounds,
                TrapCode::AssertFailed,
            ],
        }
    }
}

/// Purity classification attached to every compute graph node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PurityContract {
    Pure,
    GpuDraw,
    ImpureEffect {
        capability: String,
        origin_package: Option<String>,
        span: Span,
    },
}

/// Built-in associative operator for `PrefixScan` and `Reduce`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScanReduceOp {
    Add,
    Mul,
    Min,
    Max,
    BitAnd,
    BitOr,
    BitXor,
    Custom(FuncId),
}

impl ScanReduceOp {
    pub const fn is_commutative(self) -> bool {
        matches!(
            self,
            Self::Add | Self::Mul | Self::Min | Self::Max | Self::BitAnd | Self::BitOr | Self::BitXor
        )
    }

    pub const fn callback(self) -> Option<FuncId> {
        match self {
            Self::Custom(id) => Some(id),
            _ => None,
        }
    }
}

/// Supported primitive operators in a typed compute graph.
#[derive(Clone, Debug, PartialEq)]
pub enum GraphOp {
    Map {
        kernel: FuncId,
        input: BufferHandle,
        uniforms: Vec<BufferValue>,
    },
    Zip {
        kernel: FuncId,
        inputs: Vec<BufferHandle>,
        uniforms: Vec<BufferValue>,
    },
    Filter {
        predicate: FuncId,
        input: BufferHandle,
        stable: bool,
        uniforms: Vec<BufferValue>,
    },
    PrefixScan {
        input: BufferHandle,
        op: ScanReduceOp,
        exclusive: bool,
        identity: BufferValue,
    },
    Reduce {
        input: BufferHandle,
        op: ScanReduceOp,
        identity: BufferValue,
    },
    Scatter {
        values: BufferHandle,
        indices: BufferHandle,
        target_len: u64,
        conflict: ScatterConflict,
        identity: Option<BufferValue>,
    },
    RenderConsumer {
        vertex: FuncId,
        fragment: FuncId,
        vertices: BufferHandle,
        uniforms: Vec<BufferValue>,
        width: u32,
        height: u32,
    },
}

impl GraphOp {
    /// Collect all MIR function callbacks invoked directly by this node.
    pub fn callbacks(&self) -> Vec<FuncId> {
        match self {
            Self::Map { kernel, .. }
            | Self::Zip { kernel, .. }
            | Self::Filter {
                predicate: kernel, ..
            } => vec![*kernel],
            Self::PrefixScan { op, .. } | Self::Reduce { op, .. } => {
                op.callback().into_iter().collect()
            }
            Self::Scatter { .. } => Vec::new(),
            Self::RenderConsumer {
                vertex, fragment, ..
            } => vec![*vertex, *fragment],
        }
    }
}

/// Declaration of a typed logical buffer inside a [`ComputeGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferDecl {
    pub id: BufferId,
    pub name: String,
    pub elem_ty: Type,
    pub shape: BufferShape,
    pub layout: BufferLayoutKind,
    pub lifetime: BufferLifetime,
    pub byte_capacity: Option<u64>,
    pub span: Span,
}

/// Single node in a [`ComputeGraph`].
#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    pub id: NodeId,
    pub name: String,
    pub step: StepId,
    pub op: GraphOp,
    pub inputs: Vec<EdgeAccess>,
    pub outputs: Vec<EdgeAccess>,
    pub after: Vec<NodeId>,
    pub shape: BufferShape,
    pub layout: BufferLayoutKind,
    pub numeric: NumericPolicy,
    pub ordering: OrderingPolicy,
    pub traps: TrapPolicy,
    pub purity: PurityContract,
    pub lifetime: BufferLifetime,
    pub span: Span,
}

/// Explicit step boundary carrying state buffers from one logical step to the next.
/// Feedback cycles are legal *only* across a `StepBoundary` where `to_step > from_step`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepBoundary {
    pub from_step: StepId,
    pub to_step: StepId,
    /// `(source_version_in_from_step, next_version_in_to_step)` pairs.
    pub carried: Vec<(BufferHandle, BufferHandle)>,
    pub span: Span,
}

/// Typed compute graph over versioned buffers and explicit step boundaries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComputeGraph {
    pub name: String,
    pub buffers: Vec<BufferDecl>,
    pub external_inputs: BTreeSet<BufferHandle>,
    pub nodes: Vec<GraphNode>,
    pub step_boundaries: Vec<StepBoundary>,
    pub final_outputs: BTreeSet<BufferHandle>,
    /// Optional provenance map (`FuncId -> package name`) for cross-package diagnostics.
    pub fn_packages: BTreeMap<FuncId, String>,
    /// Optional chunk ceiling for oversized inputs (`None` means no graph-level limit).
    pub max_chunk_elements: Option<u64>,
}

impl ComputeGraph {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    pub fn add_buffer(&mut self, mut decl: BufferDecl) -> BufferId {
        let id = BufferId(self.buffers.len() as u32);
        decl.id = id;
        self.buffers.push(decl);
        id
    }

    pub fn add_node(&mut self, mut node: GraphNode) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        node.id = id;
        self.nodes.push(node);
        id
    }

    pub fn mark_input(&mut self, handle: BufferHandle) {
        self.external_inputs.insert(handle);
    }

    pub fn mark_output(&mut self, handle: BufferHandle) {
        self.final_outputs.insert(handle);
    }

    pub fn buffer(&self, id: BufferId) -> Option<&BufferDecl> {
        self.buffers.get(id.index())
    }
}

/// Execution target family considered during device selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Scalar,
    Software,
    Metal,
    Vulkan,
    WebGpu,
    D3d12,
}

/// Feature and limit profile of a candidate execution device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCapabilities {
    pub kind: DeviceKind,
    pub name: String,
    pub native_f64: bool,
    pub native_i64: bool,
    pub exact_rounding: bool,
    pub checked_overflow: bool,
    pub supports_render: bool,
    pub max_buffer_bytes: u64,
    pub max_dispatch_elements: u64,
    pub max_workgroup_size_x: u32,
}

impl DeviceCapabilities {
    pub fn scalar() -> Self {
        Self {
            kind: DeviceKind::Scalar,
            name: "scalar-vm".into(),
            native_f64: true,
            native_i64: true,
            exact_rounding: true,
            checked_overflow: true,
            supports_render: true,
            max_buffer_bytes: u64::MAX,
            max_dispatch_elements: u64::MAX,
            max_workgroup_size_x: 1,
        }
    }

    pub fn webgpu_baseline() -> Self {
        Self {
            kind: DeviceKind::WebGpu,
            name: "webgpu-baseline".into(),
            native_f64: false,
            native_i64: false,
            exact_rounding: false,
            checked_overflow: false,
            supports_render: true,
            max_buffer_bytes: 128 * 1024 * 1024,
            max_dispatch_elements: 65_535 * 64,
            max_workgroup_size_x: 256,
        }
    }

    pub fn metal_apple() -> Self {
        Self {
            kind: DeviceKind::Metal,
            name: "apple-metal".into(),
            native_f64: false,
            native_i64: true,
            exact_rounding: true,
            checked_overflow: false,
            supports_render: true,
            max_buffer_bytes: 256 * 1024 * 1024,
            max_dispatch_elements: 16 * 1024 * 1024,
            max_workgroup_size_x: 1024,
        }
    }
}

/// Structured diagnostic emitted during graph validation or device selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub node: Option<NodeId>,
    pub missing_feature: Option<&'static str>,
    pub origin_package: Option<String>,
}

impl GraphDiagnostic {
    fn new(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code,
            message: message.into(),
            span,
            node: None,
            missing_feature: None,
            origin_package: None,
        }
    }

    fn with_node(mut self, node: NodeId) -> Self {
        self.node = Some(node);
        self
    }

    fn with_feature(mut self, feature: &'static str) -> Self {
        self.missing_feature = Some(feature);
        self
    }

    fn with_package(mut self, pkg: Option<String>) -> Self {
        self.origin_package = pkg;
        self
    }
}

/// Validated execution plan for a [`ComputeGraph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedGraph {
    /// Deterministic topological execution order across all steps.
    pub order: Vec<NodeId>,
    /// Selected execution target when `select_device` runs.
    pub device: Option<DeviceKind>,
    /// Nodes whose inputs require chunked dispatch on the chosen device.
    pub chunked_nodes: Vec<NodeId>,
}
