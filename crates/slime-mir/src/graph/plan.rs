//! Fusion, liveness-based scratch reuse, tiling, reduction-tree, multi-queue overlap,
//! multi-device sharding, and direct compute-to-render planning for [`ComputeGraph`].
//!
//! Static graph validation (including cross-package callback purity) always runs first.
//! Every transformation preserves source spans, barriers, stable positions, reduction
//! trees, and first-observable failure semantics.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::ir::{Module, Operand, Projection, Rvalue, Statement, Terminator};
use crate::ops::table::{binop_spec, cast_spec, intrinsic_spec, statement_spec, unop_spec};
use crate::span::Span;
use crate::types::FuncId;

use super::plan_memory::{
    allocate_scratch, compute_buffer_bytes, compute_reused_only_peak, compute_tile_plan,
    compute_unfused_transient_bytes, count_trapping_members, emit_stage_barriers,
};
use super::{
    validate_compute_graph, BufferHandle, BufferLifetime, ComputeGraph, DeviceCapabilities,
    DeviceKind, GraphDiagnostic, GraphNode, GraphOp, NodeId, OverflowPolicy, PurityContract,
    ScanReduceOp, StepId,
};

macro_rules! plan_id {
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

plan_id!(StageId);
plan_id!(ScratchSlotId);

/// Explicit reduction tree shape preserved identically across unfused, fused, tiled, and sharded runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReductionTree {
    /// Strict left-to-right sequential fold matching `slime-vm::compute_graph`.
    #[default]
    SequentialLeft,
    /// Deterministic balanced reduction tree with fixed leaf chunk size `radix >= 2`.
    Pairwise { radix: usize },
}

/// Hardware and memory ceilings governing tiling, streaming, and scratch packing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLimits {
    pub device_kind: Option<DeviceKind>,
    pub max_working_set_bytes: u64,
    pub max_buffer_bytes: u64,
    pub max_dispatch_elements: u64,
    pub tile_alignment: u64,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            device_kind: None,
            max_working_set_bytes: 16 * 1024 * 1024,
            max_buffer_bytes: 128 * 1024 * 1024,
            max_dispatch_elements: 65_535 * 64,
            tile_alignment: 1,
        }
    }
}

impl ExecutionLimits {
    pub fn from_device(dev: &DeviceCapabilities, max_working_set_bytes: u64) -> Self {
        Self {
            device_kind: Some(dev.kind),
            max_working_set_bytes: max_working_set_bytes.max(1),
            max_buffer_bytes: dev.max_buffer_bytes,
            max_dispatch_elements: dev.max_dispatch_elements.max(1),
            tile_alignment: u64::from(dev.max_workgroup_size_x.max(1)),
        }
    }
}

/// Planning switches (disabling fusion/reuse yields an exact baseline for apples-to-apples comparisons).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanOptions {
    pub enable_fusion: bool,
    pub enable_scratch_reuse: bool,
    pub enable_tiling: bool,
    pub enable_overlap: bool,
    pub reduction_tree: ReductionTree,
    pub buffer_alignment: u64,
    pub device_count: usize,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            enable_fusion: true,
            enable_scratch_reuse: true,
            enable_tiling: true,
            enable_overlap: true,
            reduction_tree: ReductionTree::SequentialLeft,
            buffer_alignment: 256,
            device_count: 1,
        }
    }
}

impl PlanOptions {
    pub fn unfused() -> Self {
        Self {
            enable_fusion: false,
            enable_scratch_reuse: false,
            enable_tiling: true,
            enable_overlap: false,
            reduction_tree: ReductionTree::SequentialLeft,
            buffer_alignment: 256,
            device_count: 1,
        }
    }
}

/// Explicit reason a producer-consumer pair was not fused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FusionRejectReason {
    DisabledByOption,
    DifferentStep,
    ImpureStage,
    RenderBoundary,
    BarrierIntervening,
    MultiConsumer,
    ExternalOutput,
    StepBoundaryOutput,
    NumericPolicyMismatch,
    TrapPolicyMismatch,
    LayoutMismatch,
    ShapeMismatch,
    UnsupportedOpPair,
}

/// Recorded fusion merge or refusal for diagnostics and plan auditing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FusionDecision {
    pub producer: NodeId,
    pub consumer: NodeId,
    pub buffer: BufferHandle,
    pub fused: bool,
    pub reason: Option<FusionRejectReason>,
    pub producer_span: Span,
    pub consumer_span: Span,
}

/// Summary of fusion decisions across a graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FusionReport {
    pub unfused_stage_count: usize,
    pub fused_stage_count: usize,
    pub fused_decisions: Vec<FusionDecision>,
    pub rejected_decisions: Vec<FusionDecision>,
}

/// One original graph node executed inside a fused stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageMember {
    pub node: NodeId,
    pub output: Option<BufferHandle>,
    pub may_trap: bool,
}

/// Operation structure of one scheduled execution stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageKind {
    /// One or more elementwise `Map` / `Zip` nodes fused in topological order.
    Elementwise { members: Vec<StageMember> },
    /// Producer elementwise chain fused into a `Filter` and optional post-filter `Map` chain.
    Filter {
        producers: Vec<StageMember>,
        filter_node: NodeId,
        post_maps: Vec<StageMember>,
        stable: bool,
    },
    /// Producer elementwise chain fused into the leaves of a `Reduce` preserving `tree`.
    Reduce {
        producers: Vec<StageMember>,
        reduce_node: NodeId,
        tree: ReductionTree,
    },
    /// Producer elementwise chain fused into a `PrefixScan`.
    PrefixScan {
        producers: Vec<StageMember>,
        scan_node: NodeId,
    },
    /// Producer elementwise chain fused into a `Scatter` (values and/or indices).
    Scatter {
        producers: Vec<StageMember>,
        scatter_node: NodeId,
    },
    /// Render pass consuming a resident vertex buffer directly from device memory.
    Render {
        render_node: NodeId,
        resident_vertex_buffer: BufferHandle,
        direct_from_stage: Option<StageId>,
        host_copy: bool,
        implicit_readback: bool,
    },
}

/// Hazard class for a barrier inserted before a stage executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StageBarrierKind {
    ReadAfterWrite,
    WriteAfterRead,
    WriteAfterWrite,
}

/// Explicit synchronization barrier required before a stage runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StageBarrier {
    pub from_stage: StageId,
    pub kind: StageBarrierKind,
    pub buffer: BufferHandle,
    pub scratch_slot: Option<ScratchSlotId>,
}

/// Contiguous tile range assigned to one device in a multi-device execution plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceShard {
    pub device_index: usize,
    pub tile_start: u64,
    pub tile_end: u64,
    pub elem_start: u64,
    pub elem_end: u64,
}

/// Execution geometry chosen for a stage based on [`ExecutionLimits`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TilePlan {
    Untiled {
        total_elements: Option<u64>,
        working_set_bytes: u64,
    },
    Tiled {
        total_elements: Option<u64>,
        tile_elements: u64,
        tile_count: Option<u64>,
        working_set_bytes: u64,
        streaming: bool,
        shards: Vec<DeviceShard>,
    },
}

/// Single executable stage inside an [`ExecutionPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedStage {
    pub id: StageId,
    pub step: StepId,
    pub queue: u32,
    pub wait_stages: Vec<StageId>,
    pub kind: StageKind,
    pub external_inputs: Vec<BufferHandle>,
    pub outputs: Vec<BufferHandle>,
    pub eliminated_buffers: Vec<BufferHandle>,
    pub barriers: Vec<StageBarrier>,
    pub tile_plan: TilePlan,
    /// True when 2+ member nodes can trap under `TrapMode::PropagateExact`, requiring
    /// deferred consumer-trap reporting to match unfused first-observable failure order.
    pub requires_trap_deferral: bool,
    /// Optional verified MIR function synthesized by `fuse_mir::synthesize_fused_mir`.
    pub fused_mir_fn: Option<FuncId>,
    pub source_spans: Vec<(NodeId, Span)>,
}

impl PlannedStage {
    /// Original graph node IDs belonging to this stage in topological order.
    pub fn member_nodes(&self) -> Vec<NodeId> {
        match &self.kind {
            StageKind::Elementwise { members } => members.iter().map(|m| m.node).collect(),
            StageKind::Filter {
                producers,
                filter_node,
                post_maps,
                ..
            } => producers
                .iter()
                .map(|m| m.node)
                .chain(std::iter::once(*filter_node))
                .chain(post_maps.iter().map(|m| m.node))
                .collect(),
            StageKind::Reduce {
                producers,
                reduce_node,
                ..
            } => producers
                .iter()
                .map(|m| m.node)
                .chain(std::iter::once(*reduce_node))
                .collect(),
            StageKind::PrefixScan {
                producers,
                scan_node,
            } => producers
                .iter()
                .map(|m| m.node)
                .chain(std::iter::once(*scan_node))
                .collect(),
            StageKind::Scatter {
                producers,
                scatter_node,
            } => producers
                .iter()
                .map(|m| m.node)
                .chain(std::iter::once(*scatter_node))
                .collect(),
            StageKind::Render { render_node, .. } => vec![*render_node],
        }
    }
}

/// Physical reusable scratch slot backing one or more non-interfering transient buffers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScratchSlot {
    pub id: ScratchSlotId,
    pub byte_size: u64,
    pub byte_offset: u64,
    pub assigned_buffers: Vec<BufferHandle>,
}

/// Assignment of one live transient buffer to a reusable scratch slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScratchAssignment {
    pub slot: ScratchSlotId,
    pub byte_offset: u64,
    pub byte_size: u64,
    pub first_def_stage: usize,
    pub last_use_stage: usize,
}

/// Residency role assigned to a non-scratch buffer kept live across execution or frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResidentBufferRole {
    Input,
    PersistentStepState,
    DirectRenderVertex,
    RenderTarget,
    Output,
}

/// Direct compute-to-render handoff edge requiring zero host copy and zero implicit readback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectRenderBinding {
    pub producer_stage: StageId,
    pub render_stage: StageId,
    pub buffer: BufferHandle,
    pub host_copy: bool,
    pub implicit_readback: bool,
}

/// Complete liveness-colored scratch and residency plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScratchPlan {
    pub slots: Vec<ScratchSlot>,
    pub assignments: BTreeMap<BufferHandle, ScratchAssignment>,
    pub unfused_transient_bytes: u64,
    pub reused_only_peak_bytes: u64,
    pub fused_peak_bytes: u64,
    pub arena_bytes: u64,
    pub eliminated_buffers: Vec<BufferHandle>,
    pub resident_buffers: BTreeMap<BufferHandle, ResidentBufferRole>,
    pub direct_render_bindings: Vec<DirectRenderBinding>,
    pub steady_frame_growth_bytes: u64,
}

/// Validated, fused, tiled, overlapped, and memory-planned execution plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionPlan {
    pub device: Option<DeviceKind>,
    pub stages: Vec<PlannedStage>,
    pub scratch: ScratchPlan,
    pub fusion: FusionReport,
    pub reduction_tree: ReductionTree,
    pub buffer_bytes: BTreeMap<BufferHandle, u64>,
}

/// Conservative transitive check determining whether a pure MIR callback can trap at runtime.
pub fn callback_may_trap(module: &Module, root: FuncId) -> bool {
    let mut visited = HashSet::new();
    let mut stack = vec![root];
    while let Some(fid) = stack.pop() {
        if !visited.insert(fid) {
            continue;
        }
        let Some(f) = module.functions.get(fid.index()) else {
            return true;
        };
        if f.extern_c.is_some() {
            return true;
        }
        if let Some(intr) = &f.intrinsic {
            if intrinsic_spec(intr).effects.may_trap {
                return true;
            }
            continue;
        }
        for bb in &f.blocks {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { place, rvalue, .. } => {
                        if place.projections.iter().any(|p| matches!(p, Projection::Index(_))) {
                            return true;
                        }
                        if rvalue_may_trap(rvalue) {
                            return true;
                        }
                    }
                    Statement::Assert { .. } => return true,
                    Statement::Swap { a, b, .. } => {
                        if a.projections.iter().any(|p| matches!(p, Projection::Index(_)))
                            || b.projections.iter().any(|p| matches!(p, Projection::Index(_)))
                        {
                            return true;
                        }
                    }
                    Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                    other if statement_spec(other).effects.may_trap => return true,
                    _ => {}
                }
            }
            match &bb.terminator {
                Terminator::Trap { .. } | Terminator::Unreachable { .. } => return true,
                Terminator::Call { callee, dst, .. } => {
                    if dst.as_ref().is_some_and(|p| {
                        p.projections.iter().any(|pr| matches!(pr, Projection::Index(_)))
                    }) {
                        return true;
                    }
                    match callee {
                        Operand::FuncRef(cid) => stack.push(*cid),
                        _ => return true,
                    }
                }
                Terminator::Goto(_) | Terminator::Branch { .. } | Terminator::SwitchInt { .. }
                | Terminator::Return { .. } => {}
            }
        }
    }
    false
}

fn rvalue_may_trap(rvalue: &Rvalue) -> bool {
    let place_indexed = |p: &crate::ir::Place| {
        p.projections.iter().any(|pr| matches!(pr, Projection::Index(_)))
    };
    let op_indexed = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => place_indexed(p),
        Operand::Const(_) | Operand::FuncRef(_) => false,
    };
    match rvalue {
        Rvalue::Use(op) => op_indexed(op),
        Rvalue::Borrow { place, .. } | Rvalue::Len(place) => place_indexed(place),
        Rvalue::BinaryOp { op, lhs, rhs } => {
            binop_spec(*op).effects.may_trap || op_indexed(lhs) || op_indexed(rhs)
        }
        Rvalue::UnaryOp { op, operand } => unop_spec(*op).effects.may_trap || op_indexed(operand),
        Rvalue::Cast { kind, operand } => cast_spec(*kind).effects.may_trap || op_indexed(operand),
        Rvalue::Aggregate { operands, .. } => operands.iter().any(op_indexed),
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) | Rvalue::HandleParts(_) => false,
        Rvalue::TableLen { table } | Rvalue::BufferCapacity { table } | Rvalue::TableMetric { table, .. } | Rvalue::ColumnsLen { columns: table }
        | Rvalue::ColumnsCap { columns: table } | Rvalue::ColumnsViewLen { view: table } => {
            place_indexed(table)
        }
        Rvalue::EnumTag(_)
        | Rvalue::Subslice { .. }
        | Rvalue::SliceOffset { .. }
        | Rvalue::TableNew { .. }
        | Rvalue::BufferView { .. }
        | Rvalue::FreezeBuffer { .. }
        | Rvalue::TableContains { .. }
        | Rvalue::TableInsert { .. }
        | Rvalue::TableTryInsert { .. }
        | Rvalue::TableGet { .. }
        | Rvalue::TableGetMut { .. }
        | Rvalue::TableGetAt { .. }
        | Rvalue::TableHandleAt { .. }
        | Rvalue::ColumnsNew { .. }
        | Rvalue::ColumnsTryPush { .. }
        | Rvalue::ColumnsGetAt { .. }
        | Rvalue::ColumnsProject { .. }
        | Rvalue::ColumnsViewField { .. }
        | Rvalue::TableIntoColumns { .. }
        | Rvalue::ColumnsIntoTable { .. }
        | Rvalue::Alloc { .. } => true,
    }
}

fn node_may_trap(graph: &ComputeGraph, module: &Module, node: &GraphNode) -> bool {
    if node.op.callbacks().into_iter().any(|cb| callback_may_trap(module, cb)) {
        return true;
    }
    match &node.op {
        GraphOp::Map { .. } | GraphOp::Zip { .. } | GraphOp::Filter { .. }
        | GraphOp::RenderConsumer { .. } => false,
        GraphOp::PrefixScan { input, op, .. } | GraphOp::Reduce { input, op, .. } => {
            matches!(op, ScanReduceOp::Add | ScanReduceOp::Mul)
                && node.numeric.overflow == OverflowPolicy::CheckedTrap
                && (graph.buffer(input.id).is_some_and(|d| d.elem_ty.is_int())
                    || node.outputs.iter().any(|e| {
                        graph.buffer(e.buffer.id).is_some_and(|d| d.elem_ty.is_int())
                    }))
        }
        GraphOp::Scatter { .. } => true,
    }
}

pub(super) fn op_input_handles(op: &GraphOp) -> Vec<BufferHandle> {
    match op {
        GraphOp::Map { input, .. }
        | GraphOp::Filter { input, .. }
        | GraphOp::PrefixScan { input, .. }
        | GraphOp::Reduce { input, .. } => vec![*input],
        GraphOp::Zip { inputs, .. } => inputs.clone(),
        GraphOp::Scatter { values, indices, .. } => vec![*values, *indices],
        GraphOp::RenderConsumer { vertices, .. } => vec![*vertices],
    }
}

#[derive(Clone)]
pub(super) struct GroupState {
    pub(super) step: StepId,
    pub(super) kind: StageKind,
    pub(super) members: Vec<NodeId>,
    pub(super) external_inputs: BTreeSet<BufferHandle>,
    pub(super) outputs: Vec<BufferHandle>,
    pub(super) eliminated: Vec<BufferHandle>,
    pub(super) root_node: NodeId,
    pub(super) alive: bool,
}

impl GroupState {
    fn from_node(node: &GraphNode, may_trap: bool, tree: ReductionTree) -> Self {
        let out_h = node.outputs.first().map(|e| e.buffer);
        let kind = match &node.op {
            GraphOp::Map { .. } | GraphOp::Zip { .. } => StageKind::Elementwise {
                members: vec![StageMember {
                    node: node.id,
                    output: out_h,
                    may_trap,
                }],
            },
            GraphOp::Filter { stable, .. } => StageKind::Filter {
                producers: Vec::new(),
                filter_node: node.id,
                post_maps: Vec::new(),
                stable: *stable,
            },
            GraphOp::Reduce { .. } => StageKind::Reduce {
                producers: Vec::new(),
                reduce_node: node.id,
                tree,
            },
            GraphOp::PrefixScan { .. } => StageKind::PrefixScan {
                producers: Vec::new(),
                scan_node: node.id,
            },
            GraphOp::Scatter { .. } => StageKind::Scatter {
                producers: Vec::new(),
                scatter_node: node.id,
            },
            GraphOp::RenderConsumer { vertices, .. } => StageKind::Render {
                render_node: node.id,
                resident_vertex_buffer: *vertices,
                direct_from_stage: None,
                host_copy: false,
                implicit_readback: false,
            },
        };
        let mut ext = BTreeSet::new();
        for e in &node.inputs {
            ext.insert(e.buffer);
        }
        for h in op_input_handles(&node.op) {
            ext.insert(h);
        }
        Self {
            step: node.step,
            kind,
            members: vec![node.id],
            external_inputs: ext,
            outputs: node.outputs.iter().map(|e| e.buffer).collect(),
            eliminated: Vec::new(),
            root_node: node.id,
            alive: true,
        }
    }
}

/// Validate `graph` (purity first), then fuse compatible pure stages, plan tiles and
/// device shards, assign overlap queues, color reusable scratch by liveness, and link
/// compute outputs straight to render consumers.
pub fn plan_execution(
    graph: &ComputeGraph,
    module: &Module,
    limits: &ExecutionLimits,
    options: &PlanOptions,
) -> Result<ExecutionPlan, Vec<GraphDiagnostic>> {
    let validated = validate_compute_graph(graph, module)?;
    let n = graph.nodes.len();
    let may_trap: Vec<bool> = graph
        .nodes
        .iter()
        .map(|nd| node_may_trap(graph, module, nd))
        .collect();

    // Index all buffer consumers, step-boundary carriers, and producers.
    let mut producers: BTreeMap<BufferHandle, NodeId> = BTreeMap::new();
    let mut consumers: BTreeMap<BufferHandle, BTreeSet<NodeId>> = BTreeMap::new();
    for node in &graph.nodes {
        for out in &node.outputs {
            producers.entry(out.buffer).or_insert(node.id);
        }
        for inp in &node.inputs {
            consumers.entry(inp.buffer).or_default().insert(node.id);
        }
        for h in op_input_handles(&node.op) {
            consumers.entry(h).or_default().insert(node.id);
        }
    }
    let mut sb_sources = BTreeSet::new();
    let mut sb_dsts = BTreeSet::new();
    for sb in &graph.step_boundaries {
        for &(src, dst) in &sb.carried {
            sb_sources.insert(src);
            sb_dsts.insert(dst);
        }
    }

    let mut groups: Vec<GroupState> = graph
        .nodes
        .iter()
        .map(|nd| GroupState::from_node(nd, may_trap[nd.id.index()], options.reduction_tree))
        .collect();
    let mut group_of: Vec<usize> = (0..n).collect();
    let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for node in &graph.nodes {
        for &dep in &node.after {
            if dep.index() < n && graph.nodes[dep.index()].step == node.step {
                adj[dep.index()].insert(node.id.index());
            }
        }
        let mut all_in: BTreeSet<BufferHandle> = node.inputs.iter().map(|e| e.buffer).collect();
        all_in.extend(op_input_handles(&node.op));
        for h in all_in {
            if let Some(&prod) = producers.get(&h) {
                if graph.nodes[prod.index()].step == node.step && prod != node.id {
                    adj[prod.index()].insert(node.id.index());
                }
            }
        }
    }

    let topo_pos: Vec<usize> = {
        let mut p = vec![0usize; n];
        for (i, &nid) in validated.order.iter().enumerate() {
            p[nid.index()] = i;
        }
        p
    };
    // Check every direct producer -> consumer edge in deterministic topological order.
    let mut fused_decisions = Vec::new();
    let mut rejected_decisions = Vec::new();
    let mut seen_pairs = BTreeSet::new();
    for &c_nid in &validated.order {
        let c_node = &graph.nodes[c_nid.index()];
        let mut c_inputs: Vec<BufferHandle> = c_node.inputs.iter().map(|e| e.buffer).collect();
        for h in op_input_handles(&c_node.op) {
            if !c_inputs.contains(&h) {
                c_inputs.push(h);
            }
        }
        for mid in c_inputs {
            let Some(&p_nid) = producers.get(&mid) else {
                continue;
            };
            if !seen_pairs.insert((p_nid, c_nid, mid)) {
                continue;
            }
            let p_node = &graph.nodes[p_nid.index()];
            let pg = group_of[p_nid.index()];
            let cg = group_of[c_nid.index()];
            if pg == cg || !groups[pg].alive || !groups[cg].alive {
                continue;
            }
            let decision_reason = if !options.enable_fusion {
                Some(FusionRejectReason::DisabledByOption)
            } else {
                check_fusion_legality(
                    graph,
                    &groups,
                    &adj,
                    &consumers,
                    &sb_sources,
                    pg,
                    cg,
                    p_node,
                    c_node,
                    mid,
                )
            };
            if let Some(reason) = decision_reason {
                rejected_decisions.push(FusionDecision {
                    producer: p_nid,
                    consumer: c_nid,
                    buffer: mid,
                    fused: false,
                    reason: Some(reason),
                    producer_span: p_node.span,
                    consumer_span: c_node.span,
                });
                continue;
            }
            if merge_groups(&mut groups, &mut group_of, &mut adj, pg, cg, mid, &may_trap, &topo_pos) {
                fused_decisions.push(FusionDecision {
                    producer: p_nid,
                    consumer: c_nid,
                    buffer: mid,
                    fused: true,
                    reason: None,
                    producer_span: p_node.span,
                    consumer_span: c_node.span,
                });
            } else {
                rejected_decisions.push(FusionDecision {
                    producer: p_nid,
                    consumer: c_nid,
                    buffer: mid,
                    fused: false,
                    reason: Some(FusionRejectReason::UnsupportedOpPair),
                    producer_span: p_node.span,
                    consumer_span: c_node.span,
                });
            }
        }
    }

    // Topological sort of surviving stage groups, partitioned deterministically by StepId.
    let live_ids: Vec<usize> = (0..n).filter(|&i| groups[i].alive).collect();
    let stage_order = topo_sort_groups(&groups, &adj, &live_ids);
    let mut group_to_stage: BTreeMap<usize, StageId> = BTreeMap::new();
    for (idx, &gid) in stage_order.iter().enumerate() {
        group_to_stage.insert(gid, StageId(idx as u32));
    }

    // Queue overlap assignment within each step.
    let stage_adj = build_stage_adj(&stage_order, &adj, &group_to_stage);
    let stage_queues = assign_queues(&groups, &stage_order, &stage_adj, options.enable_overlap);

    // Exact buffer byte sizes (checked arithmetic).
    let mut diags = Vec::new();
    let buffer_bytes = compute_buffer_bytes(graph, module, limits, &mut diags);

    // Assemble final stages (before barriers and scratch).
    let mut eliminated_all = Vec::new();
    let mut buffer_producer_stage: BTreeMap<BufferHandle, StageId> = BTreeMap::new();
    for (idx, &gid) in stage_order.iter().enumerate() {
        let sid = StageId(idx as u32);
        for &out in &groups[gid].outputs {
            buffer_producer_stage.insert(out, sid);
        }
        eliminated_all.extend(groups[gid].eliminated.iter().copied());
    }
    eliminated_all.sort();
    eliminated_all.dedup();

    let mut stages = Vec::with_capacity(stage_order.len());
    let mut direct_render_bindings = Vec::new();
    for (idx, &gid) in stage_order.iter().enumerate() {
        let g = &groups[gid];
        let sid = StageId(idx as u32);
        let wait_stages: Vec<StageId> = (0..idx)
            .filter(|&pi| stage_adj[pi].contains(&idx))
            .map(|pi| StageId(pi as u32))
            .collect();
        let mut kind = g.kind.clone();
        if let StageKind::Render {
            resident_vertex_buffer,
            ref mut direct_from_stage,
            ref mut host_copy,
            ref mut implicit_readback,
            ..
        } = kind
        {
            if let Some(&ps) = buffer_producer_stage.get(&resident_vertex_buffer) {
                *direct_from_stage = Some(ps);
                *host_copy = false;
                *implicit_readback = false;
                direct_render_bindings.push(DirectRenderBinding {
                    producer_stage: ps,
                    render_stage: sid,
                    buffer: resident_vertex_buffer,
                    host_copy: false,
                    implicit_readback: false,
                });
            }
        }
        let tile_plan = compute_tile_plan(
            graph,
            module,
            g,
            limits,
            options,
            &mut diags,
        );
        let trap_count = count_trapping_members(graph, &kind, &may_trap);
        let requires_trap_deferral = trap_count >= 2;
        let source_spans: Vec<(NodeId, Span)> = g
            .members
            .iter()
            .map(|&nid| (nid, graph.nodes[nid.index()].span))
            .collect();
        stages.push(PlannedStage {
            id: sid,
            step: g.step,
            queue: stage_queues[idx],
            wait_stages,
            kind,
            external_inputs: g.external_inputs.iter().copied().collect(),
            outputs: g.outputs.clone(),
            eliminated_buffers: g.eliminated.clone(),
            barriers: Vec::new(),
            tile_plan,
            requires_trap_deferral,
            fused_mir_fn: None,
            source_spans,
        });
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    // Liveness-based scratch allocation + apples-to-apples unfused/reused-only baselines.
    let direct_render_bufs: BTreeSet<BufferHandle> =
        direct_render_bindings.iter().map(|b| b.buffer).collect();
    let alignment = options.buffer_alignment.max(1);
    let unfused_transient_bytes = compute_unfused_transient_bytes(
        graph,
        &sb_sources,
        &sb_dsts,
        &direct_render_bufs,
        &buffer_bytes,
        alignment,
    );
    let reused_only_peak_bytes = compute_reused_only_peak(
        graph,
        &validated.order,
        &sb_sources,
        &sb_dsts,
        &direct_render_bufs,
        &buffer_bytes,
        alignment,
    );
    let mut scratch = allocate_scratch(
        graph,
        &stages,
        &stage_adj,
        &eliminated_all,
        &sb_sources,
        &sb_dsts,
        &buffer_bytes,
        options,
        unfused_transient_bytes,
        reused_only_peak_bytes,
        direct_render_bindings,
    );

    // Emit explicit RAW/WAR/WAW barriers across buffers and reused scratch slots.
    emit_stage_barriers(&mut stages, &scratch.assignments);

    // Verify scratch stays strictly aligned and accounted.
    scratch.arena_bytes = scratch
        .slots
        .last()
        .map_or(0, |s| s.byte_offset.saturating_add(s.byte_size));

    let fusion = FusionReport {
        unfused_stage_count: n,
        fused_stage_count: stages.len(),
        fused_decisions,
        rejected_decisions,
    };

    Ok(ExecutionPlan {
        device: limits.device_kind,
        stages,
        scratch,
        fusion,
        reduction_tree: options.reduction_tree,
        buffer_bytes,
    })
}

#[allow(clippy::too_many_arguments)]
fn check_fusion_legality(
    graph: &ComputeGraph,
    groups: &[GroupState],
    adj: &[BTreeSet<usize>],
    consumers: &BTreeMap<BufferHandle, BTreeSet<NodeId>>,
    sb_sources: &BTreeSet<BufferHandle>,
    pg: usize,
    cg: usize,
    p_node: &GraphNode,
    c_node: &GraphNode,
    mid: BufferHandle,
) -> Option<FusionRejectReason> {
    if groups[pg].step != groups[cg].step {
        return Some(FusionRejectReason::DifferentStep);
    }
    if matches!(p_node.op, GraphOp::RenderConsumer { .. })
        || matches!(c_node.op, GraphOp::RenderConsumer { .. })
        || matches!(groups[pg].kind, StageKind::Render { .. })
        || matches!(groups[cg].kind, StageKind::Render { .. })
    {
        return Some(FusionRejectReason::RenderBoundary);
    }
    if p_node.purity != PurityContract::Pure || c_node.purity != PurityContract::Pure {
        return Some(FusionRejectReason::ImpureStage);
    }
    let Some(mid_decl) = graph.buffer(mid.id) else {
        return Some(FusionRejectReason::ExternalOutput);
    };
    if graph.final_outputs.contains(&mid) || mid_decl.lifetime != BufferLifetime::Transient {
        return Some(FusionRejectReason::ExternalOutput);
    }
    if sb_sources.contains(&mid) {
        return Some(FusionRejectReason::StepBoundaryOutput);
    }
    let c_members: BTreeSet<NodeId> = groups[cg].members.iter().copied().collect();
    if let Some(cs) = consumers.get(&mid) {
        if cs.iter().any(|nid| !c_members.contains(nid)) {
            return Some(FusionRejectReason::MultiConsumer);
        }
    }
    if groups[pg].outputs.len() != 1 || groups[pg].outputs[0] != mid {
        return Some(FusionRejectReason::MultiConsumer);
    }
    let p_root = &graph.nodes[groups[pg].root_node.index()];
    let c_root = &graph.nodes[groups[cg].root_node.index()];
    if p_node.layout != c_node.layout || p_root.layout != c_root.layout {
        return Some(FusionRejectReason::LayoutMismatch);
    }
    if p_node.numeric != c_node.numeric || p_root.numeric != c_root.numeric {
        return Some(FusionRejectReason::NumericPolicyMismatch);
    }
    if p_node.traps != c_node.traps || p_root.traps != c_root.traps {
        return Some(FusionRejectReason::TrapPolicyMismatch);
    }
    // Check shape compatibility (Scatter's producer matches `values`/`indices`, not `target_len`).
    let shape_ok = match &c_node.op {
        GraphOp::Scatter {
            values, indices, ..
        } => {
            let target_edge = if mid == *values {
                graph.buffer(values.id)
            } else if mid == *indices {
                graph.buffer(indices.id)
            } else {
                None
            };
            target_edge.is_some_and(|d| p_node.shape.compatible_with(&d.shape))
        }
        _ => p_node.shape.compatible_with(&c_node.shape),
    };
    if !shape_ok {
        return Some(FusionRejectReason::ShapeMismatch);
    }
    // Refuse fusion if any intermediate live group lies on a path pg ->+ X ->+ cg.
    if has_intervening_path(groups, adj, pg, cg) {
        return Some(FusionRejectReason::BarrierIntervening);
    }
    // Op-pair legality.
    let pair_ok = match (&groups[pg].kind, &groups[cg].kind) {
        (StageKind::Elementwise { .. }, StageKind::Elementwise { .. }) => true,
        (
            StageKind::Elementwise { .. },
            StageKind::Filter { post_maps, .. },
        ) => post_maps.is_empty(),
        (StageKind::Elementwise { .. }, StageKind::Reduce { .. }) => true,
        (StageKind::Elementwise { .. }, StageKind::PrefixScan { .. }) => true,
        (StageKind::Elementwise { .. }, StageKind::Scatter { .. }) => true,
        (StageKind::Filter { .. }, StageKind::Elementwise { members }) => {
            members.len() == 1 && matches!(graph.nodes[members[0].node.index()].op, GraphOp::Map { .. })
        }
        _ => false,
    };
    if !pair_ok {
        return Some(FusionRejectReason::UnsupportedOpPair);
    }
    None
}

fn has_intervening_path(
    groups: &[GroupState],
    adj: &[BTreeSet<usize>],
    src: usize,
    dst: usize,
) -> bool {
    let mut stack: Vec<usize> = adj[src].iter().copied().filter(|&x| x != dst).collect();
    let mut visited = HashSet::new();
    while let Some(cur) = stack.pop() {
        if !visited.insert(cur) || !groups[cur].alive {
            continue;
        }
        if adj[cur].contains(&dst) {
            return true;
        }
        for &next in &adj[cur] {
            if next != dst && groups[next].alive {
                stack.push(next);
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn merge_groups(
    groups: &mut [GroupState],
    group_of: &mut [usize],
    adj: &mut [BTreeSet<usize>],
    pg: usize,
    cg: usize,
    mid: BufferHandle,
    may_trap: &[bool],
    topo_pos: &[usize],
) -> bool {
    let p_state = groups[pg].clone();
    let c_kind = groups[cg].kind.clone();
    let mut fused_root = groups[cg].root_node;
    let new_kind = match (p_state.kind, c_kind) {
        (StageKind::Elementwise { mut members }, StageKind::Elementwise { members: cm }) => {
            members.extend(cm);
            members.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::Elementwise { members }
        }
        (
            StageKind::Elementwise { members },
            StageKind::Filter {
                mut producers,
                filter_node,
                post_maps,
                stable,
            },
        ) => {
            producers.extend(members);
            producers.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::Filter {
                producers,
                filter_node,
                post_maps,
                stable,
            }
        }
        (
            StageKind::Elementwise { members },
            StageKind::Reduce {
                mut producers,
                reduce_node,
                tree,
            },
        ) => {
            producers.extend(members);
            producers.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::Reduce {
                producers,
                reduce_node,
                tree,
            }
        }
        (
            StageKind::Elementwise { members },
            StageKind::PrefixScan {
                mut producers,
                scan_node,
            },
        ) => {
            producers.extend(members);
            producers.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::PrefixScan {
                producers,
                scan_node,
            }
        }
        (
            StageKind::Elementwise { members },
            StageKind::Scatter {
                mut producers,
                scatter_node,
            },
        ) => {
            producers.extend(members);
            producers.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::Scatter {
                producers,
                scatter_node,
            }
        }
        (
            StageKind::Filter {
                producers,
                filter_node,
                mut post_maps,
                stable,
            },
            StageKind::Elementwise { members },
        ) => {
            fused_root = p_state.root_node;
            for m in members {
                post_maps.push(StageMember {
                    node: m.node,
                    output: m.output,
                    may_trap: may_trap[m.node.index()],
                });
            }
            post_maps.sort_by_key(|m| topo_pos[m.node.index()]);
            StageKind::Filter {
                producers,
                filter_node,
                post_maps,
                stable,
            }
        }
        _ => return false,
    };

    groups[cg].kind = new_kind;
    groups[cg].root_node = fused_root;
    let mut merged_members = p_state.members;
    merged_members.extend(groups[cg].members.iter().copied());
    merged_members.sort_by_key(|nid| topo_pos[nid.index()]);
    groups[cg].members = merged_members;
    groups[cg].external_inputs.remove(&mid);
    groups[cg].external_inputs.extend(p_state.external_inputs);
    groups[cg].eliminated.extend(p_state.eliminated);
    groups[cg].eliminated.push(mid);
    groups[pg].alive = false;

    for slot in group_of.iter_mut() {
        if *slot == pg {
            *slot = cg;
        }
    }
    // Redirect all incoming and outgoing edges from pg onto cg without self-loops.
    let p_out: Vec<usize> = adj[pg].iter().copied().filter(|&x| x != cg).collect();
    adj[pg].clear();
    adj[cg].extend(p_out);
    for (idx, nbrs) in adj.iter_mut().enumerate() {
        if idx != cg && nbrs.remove(&pg) {
            nbrs.insert(cg);
        }
    }
    true
}

fn topo_sort_groups(
    groups: &[GroupState],
    adj: &[BTreeSet<usize>],
    live_ids: &[usize],
) -> Vec<usize> {
    let live_set: HashSet<usize> = live_ids.iter().copied().collect();
    let mut indeg: BTreeMap<usize, usize> = live_ids.iter().map(|&id| (id, 0)).collect();
    for &id in live_ids {
        for &next in &adj[id] {
            if live_set.contains(&next) {
                *indeg.entry(next).or_insert(0) += 1;
            }
        }
    }
    let mut ready: BTreeSet<(StepId, NodeId, usize)> = BTreeSet::new();
    for (&id, &d) in &indeg {
        if d == 0 {
            let min_nid = groups[id].members.iter().copied().min().unwrap_or(NodeId(0));
            ready.insert((groups[id].step, min_nid, id));
        }
    }
    let mut order = Vec::with_capacity(live_ids.len());
    while let Some((_, _, gid)) = ready.pop_first() {
        order.push(gid);
        for &next in &adj[gid] {
            if let Some(d) = indeg.get_mut(&next) {
                *d -= 1;
                if *d == 0 {
                    let min_nid = groups[next].members.iter().copied().min().unwrap_or(NodeId(0));
                    ready.insert((groups[next].step, min_nid, next));
                }
            }
        }
    }
    order
}

fn build_stage_adj(
    stage_order: &[usize],
    adj: &[BTreeSet<usize>],
    group_to_stage: &BTreeMap<usize, StageId>,
) -> Vec<BTreeSet<usize>> {
    let mut out = vec![BTreeSet::new(); stage_order.len()];
    for (si, &gid) in stage_order.iter().enumerate() {
        for &next_g in &adj[gid] {
            if let Some(&next_s) = group_to_stage.get(&next_g) {
                if next_s.index() != si {
                    out[si].insert(next_s.index());
                }
            }
        }
    }
    out
}

pub(super) fn compute_stage_reach(stage_adj: &[BTreeSet<usize>]) -> Vec<HashSet<usize>> {
    let mut out = vec![HashSet::new(); stage_adj.len()];
    for s in 0..stage_adj.len() {
        let mut stack: Vec<usize> = stage_adj[s].iter().copied().collect();
        while let Some(cur) = stack.pop() {
            if out[s].insert(cur) {
                stack.extend(stage_adj[cur].iter().copied());
            }
        }
    }
    out
}

fn assign_queues(
    groups: &[GroupState],
    stage_order: &[usize],
    stage_adj: &[BTreeSet<usize>],
    enable_overlap: bool,
) -> Vec<u32> {
    let k = stage_order.len();
    let mut queues = vec![0u32; k];
    if !enable_overlap {
        return queues;
    }
    let reach = compute_stage_reach(stage_adj);
    for i in 0..k {
        let step_i = groups[stage_order[i]].step;
        let mut busy = BTreeSet::new();
        for j in 0..i {
            if groups[stage_order[j]].step != step_i {
                continue;
            }
            if !reach[j].contains(&i) && !reach[i].contains(&j) {
                busy.insert(queues[j]);
            }
        }
        let mut q = 0u32;
        while busy.contains(&q) {
            q += 1;
        }
        queues[i] = q;
    }
    queues
}
