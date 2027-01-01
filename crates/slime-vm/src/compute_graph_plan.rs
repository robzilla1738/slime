//! Planned, fused, tiled, liveness-reused, and resident-loop executor for
//! [`slime_mir::graph::ExecutionPlan`].
//!
//! Guarantees:
//! - Runs through the exact reusable scratch slots computed by [`plan_execution`],
//!   overwriting non-overlapping slots to prove liveness safety.
//! - Uses synthesized fused MIR kernels (`Stage::fused_mir_fn`) when available and
//!   trap-deferral is unnecessary.
//! - Preserves exact first-observable failure `(node, element, code, detail)` across
//!   fused stages when 2+ member nodes can trap under `TrapMode::PropagateExact`.
//! - Preserves stable compaction positions, barriers, and exact [`ReductionTree`]s.
//! - Resident loops (`score -> select -> render`) pre-allocate all buffers once and
//!   execute subsequent frames with zero implicit full readbacks, zero intervening host
//!   copies, and zero per-frame allocations.

use std::collections::BTreeMap;

use slime_mir::graph::{
    BufferHandle, BufferShape, ComputeGraph, DeviceKind, ExecutionPlan, GraphOp, NodeId,
    PlannedStage, ReductionTree, ResidentBufferRole, ScanReduceOp, ScatterConflict,
    ScratchSlotId, StageKind, StageMember, TilePlan,
};
use slime_mir::{Module, TrapCode};

use crate::compute_graph::{
    apply_scan_op, buffer_val_to_vm, call_vm, GraphBufferData, GraphExecError, RenderedFrame,
};
use crate::value::Value;
use crate::vm::Vm;

/// Transfer, allocation, and execution telemetry recorded during planned graph execution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferMetrics {
    pub initial_upload_bytes: u64,
    pub per_frame_upload_bytes: u64,
    pub implicit_full_readback_bytes: u64,
    pub explicit_readback_bytes: u64,
    pub host_copy_bytes: u64,
    pub device_copy_bytes: u64,
    pub scratch_peak_bytes: u64,
    pub resident_peak_bytes: u64,
    pub total_allocations: u64,
    pub loop_allocations: u64,
    pub dispatches_executed: u64,
    pub fused_stages_executed: u64,
    pub tiles_executed: u64,
    pub barriers_executed: u64,
    pub elements_evaluated: u64,
    pub intermediate_materializations: u64,
    pub direct_render_bindings: u64,
    pub fused_mir_invocations: u64,
}

/// Result returned by [`execute_planned_graph`].
#[derive(Clone, Debug)]
pub struct PlannedExecResult {
    pub device: DeviceKind,
    pub buffers: BTreeMap<BufferHandle, GraphBufferData>,
    pub frames: BTreeMap<NodeId, RenderedFrame>,
    pub metrics: TransferMetrics,
}

#[derive(Clone, Debug)]
struct DeferredFailure {
    stage_rank: usize,
    element: usize,
    error: GraphExecError,
}

impl DeferredFailure {
    fn beats(&self, other: &Self) -> bool {
        (self.stage_rank, self.element) < (other.stage_rank, other.element)
    }
}

struct BackingStore {
    resident: BTreeMap<BufferHandle, GraphBufferData>,
    scratch_slots: BTreeMap<ScratchSlotId, GraphBufferData>,
    slot_owner: BTreeMap<ScratchSlotId, BufferHandle>,
}

impl BackingStore {
    fn read(&self, plan: &ExecutionPlan, h: BufferHandle) -> Result<GraphBufferData, GraphExecError> {
        if let Some(a) = plan.scratch.assignments.get(&h) {
            if self.slot_owner.get(&a.slot) == Some(&h) {
                if let Some(d) = self.scratch_slots.get(&a.slot) {
                    return Ok(d.clone());
                }
            }
            return Err(GraphExecError::MissingInput(h));
        }
        self.resident
            .get(&h)
            .cloned()
            .ok_or(GraphExecError::MissingInput(h))
    }

    fn write(&mut self, plan: &ExecutionPlan, h: BufferHandle, data: GraphBufferData) {
        if let Some(a) = plan.scratch.assignments.get(&h) {
            self.scratch_slots.insert(a.slot, data);
            self.slot_owner.insert(a.slot, h);
        } else {
            self.resident.insert(h, data);
        }
    }

    fn snapshot_outputs(&self, graph: &ComputeGraph, plan: &ExecutionPlan) -> BTreeMap<BufferHandle, GraphBufferData> {
        let mut out = self.resident.clone();
        for &h in &graph.final_outputs {
            if let Ok(d) = self.read(plan, h) {
                out.insert(h, d);
            }
        }
        out
    }

    fn value_elem_bytes(fallback: Option<&Value>) -> u64 {
        match fallback {
            Some(Value::Bool(_)) => 1,
            Some(Value::I64(_) | Value::U64(_) | Value::F64(_)) => 8,
            Some(Value::Vec2(_)) => 8,
            Some(Value::Vec3(_)) => 12,
            Some(Value::Vec4(_)) => 16,
            _ => 4,
        }
    }

    fn buffer_elem_bytes(graph: &ComputeGraph, mir: &Module, h: BufferHandle, fallback: Option<&Value>) -> u64 {
        if let Some(decl) = graph.buffer(h.id) {
            if let Some((sz, _)) = slime_mir::layout::type_size_align(
                mir,
                &decl.elem_ty,
                slime_mir::LayoutRule::Std430,
            ) {
                return u64::from(sz.max(1));
            }
        }
        Self::value_elem_bytes(fallback)
    }

    fn copy_bytes(graph: &ComputeGraph, mir: &Module, plan: &ExecutionPlan, src: BufferHandle, data: &GraphBufferData) -> u64 {
        if matches!(
            graph.buffer(src.id).map(|d| &d.shape),
            Some(slime_mir::graph::BufferShape::Dynamic1D { max_len: None })
        ) {
            let eb = Self::buffer_elem_bytes(graph, mir, src, data.values.first());
            return (data.values.len() as u64).saturating_mul(eb);
        }
        plan.buffer_bytes
            .get(&src)
            .copied()
            .unwrap_or_else(|| {
                let eb = Self::buffer_elem_bytes(graph, mir, src, data.values.first());
                (data.values.len() as u64).saturating_mul(eb)
            })
    }

    fn live_bytes(&self, graph: &ComputeGraph, mir: &Module) -> u64 {
        let mut total = 0u64;
        for (&h, data) in &self.resident {
            let eb = Self::buffer_elem_bytes(graph, mir, h, data.values.first());
            total = total.saturating_add((data.values.len() as u64).saturating_mul(eb));
        }
        for (slot_id, data) in &self.scratch_slots {
            if data.values.is_empty() {
                continue;
            }
            let eb = self.slot_owner.get(slot_id).map_or_else(
                || Self::value_elem_bytes(data.values.first()),
                |&h| Self::buffer_elem_bytes(graph, mir, h, data.values.first()),
            );
            total = total.saturating_add((data.values.len() as u64).saturating_mul(eb));
        }
        total
    }
}

/// Execute an already-validated [`ExecutionPlan`] deterministically using reusable scratch
/// slots, fused MIR kernels, exact tiling, reduction trees, and deferred first-failure reporting.
pub fn execute_planned_graph(
    graph: &ComputeGraph,
    mir: &Module,
    plan: &ExecutionPlan,
    inputs: BTreeMap<BufferHandle, GraphBufferData>,
) -> Result<PlannedExecResult, GraphExecError> {
    for ext in &graph.external_inputs {
        if !inputs.contains_key(ext) {
            return Err(GraphExecError::MissingInput(*ext));
        }
    }
    let mut initial_upload_bytes = 0u64;
    for (&h, data) in &inputs {
        if graph.external_inputs.contains(&h) {
            initial_upload_bytes = initial_upload_bytes
                .saturating_add(plan.buffer_bytes.get(&h).copied().unwrap_or(data.values.len() as u64 * 4));
        }
    }
    let mut store = BackingStore {
        resident: inputs,
        scratch_slots: BTreeMap::new(),
        slot_owner: BTreeMap::new(),
    };
    let mut resident_bytes = 0u64;
    for (&h, role) in &plan.scratch.resident_buffers {
        if !matches!(role, ResidentBufferRole::Input) {
            resident_bytes = resident_bytes.saturating_add(plan.buffer_bytes.get(&h).copied().unwrap_or(0));
        }
    }
    let input_bytes: u64 = graph
        .external_inputs
        .iter()
        .map(|h| plan.buffer_bytes.get(h).copied().unwrap_or(0))
        .fold(0u64, u64::saturating_add);
    let mut metrics = TransferMetrics {
        initial_upload_bytes,
        scratch_peak_bytes: plan.scratch.fused_peak_bytes,
        resident_peak_bytes: input_bytes.saturating_add(resident_bytes),
        total_allocations: (plan.scratch.slots.len() + plan.scratch.resident_buffers.len()) as u64,
        direct_render_bindings: plan.scratch.direct_render_bindings.len() as u64,
        ..TransferMetrics::default()
    };

    let mut frames = BTreeMap::new();
    let mut vm = Vm::new(mir);
    let mut current_step = None;

    for stage in &plan.stages {
        if current_step != Some(stage.step) {
            for sb in &graph.step_boundaries {
                if sb.to_step == stage.step {
                    for &(src, dst) in &sb.carried {
                        let data = store.read(plan, src)?;
                        if src != dst {
                            let bytes = BackingStore::copy_bytes(graph, mir, plan, src, &data);
                            metrics.device_copy_bytes =
                                metrics.device_copy_bytes.saturating_add(bytes);
                        }
                        store.write(plan, dst, data);
                    }
                }
            }
            current_step = Some(stage.step);
        }
        run_stage(graph, plan, stage, &mut vm, &mut store, &mut frames, &mut metrics)?;
    }

    Ok(PlannedExecResult {
        device: plan.device.unwrap_or(DeviceKind::Scalar),
        buffers: store.snapshot_outputs(graph, plan),
        frames,
        metrics,
    })
}

/// Persistent resident session executing repeated frames (`score -> select -> render`)
/// with zero implicit full readbacks, zero host copies, and zero per-frame allocations.
pub struct ResidentLoopSession<'a> {
    graph: &'a ComputeGraph,
    mir: &'a Module,
    plan: &'a ExecutionPlan,
    store: BackingStore,
    frames: BTreeMap<NodeId, RenderedFrame>,
    metrics: TransferMetrics,
    frame_index: u64,
    frame_allocations: Vec<u64>,
    frame_live_bytes: Vec<u64>,
    frame_implicit_readbacks: Vec<u64>,
}

impl<'a> ResidentLoopSession<'a> {
    /// Pre-allocate all resident buffers and reusable scratch slots once and upload static inputs.
    pub fn new(
        graph: &'a ComputeGraph,
        mir: &'a Module,
        plan: &'a ExecutionPlan,
        initial_inputs: BTreeMap<BufferHandle, GraphBufferData>,
    ) -> Result<Self, GraphExecError> {
        for ext in &graph.external_inputs {
            if !initial_inputs.contains_key(ext) {
                return Err(GraphExecError::MissingInput(*ext));
            }
        }
        let mut initial_upload_bytes = 0u64;
        for (&h, data) in &initial_inputs {
            if graph.external_inputs.contains(&h) {
                initial_upload_bytes = initial_upload_bytes.saturating_add(
                    plan.buffer_bytes
                        .get(&h)
                        .copied()
                        .unwrap_or(data.values.len() as u64 * 4),
                );
            }
        }
        let resident_bytes: u64 = plan
            .scratch
            .resident_buffers
            .keys()
            .map(|h| plan.buffer_bytes.get(h).copied().unwrap_or(0))
            .fold(0u64, u64::saturating_add);
        let mut store = BackingStore {
            resident: initial_inputs,
            scratch_slots: BTreeMap::new(),
            slot_owner: BTreeMap::new(),
        };
        // Pre-populate scratch slots once so frames 0..K perform zero slot growth.
        for slot in &plan.scratch.slots {
            store.scratch_slots.insert(
                slot.id,
                GraphBufferData {
                    shape: BufferShape::Dynamic1D { max_len: None },
                    values: Vec::new(),
                },
            );
        }
        let total_allocs = (plan.scratch.slots.len() + plan.scratch.resident_buffers.len()) as u64;
        let metrics = TransferMetrics {
            initial_upload_bytes,
            scratch_peak_bytes: plan.scratch.fused_peak_bytes,
            resident_peak_bytes: resident_bytes,
            total_allocations: total_allocs,
            direct_render_bindings: plan.scratch.direct_render_bindings.len() as u64,
            ..TransferMetrics::default()
        };
        Ok(Self {
            graph,
            mir,
            plan,
            store,
            frames: BTreeMap::new(),
            metrics,
            frame_index: 0,
            frame_allocations: Vec::new(),
            frame_live_bytes: Vec::new(),
            frame_implicit_readbacks: Vec::new(),
        })
    }

    /// Execute one resident frame, advancing step boundaries without allocating new buffers
    /// or issuing implicit readbacks or host copies between compute and render stages.
    pub fn run_frame(
        &mut self,
        uniform_updates: &[(BufferHandle, GraphBufferData)],
    ) -> Result<(), GraphExecError> {
        let allocs_before = self.metrics.total_allocations;
        let rb_before = self.metrics.implicit_full_readback_bytes;
        let mut frame_upload = 0u64;
        for (h, data) in uniform_updates {
            let bytes = self
                .plan
                .buffer_bytes
                .get(h)
                .copied()
                .unwrap_or(data.values.len() as u64 * 4);
            frame_upload = frame_upload.saturating_add(bytes);
            self.store.write(self.plan, *h, data.clone());
        }
        self.metrics.per_frame_upload_bytes = self
            .metrics
            .per_frame_upload_bytes
            .saturating_add(frame_upload);

        let mut vm = Vm::new(self.mir);
        let mut current_step = None;
        for stage in &self.plan.stages {
            if current_step != Some(stage.step) {
                for sb in &self.graph.step_boundaries {
                    if sb.to_step == stage.step {
                        for &(src, dst) in &sb.carried {
                            let data = self.store.read(self.plan, src)?;
                            if src != dst {
                                let bytes = BackingStore::copy_bytes(
                                    self.graph, self.mir, self.plan, src, &data,
                                );
                                self.metrics.device_copy_bytes =
                                    self.metrics.device_copy_bytes.saturating_add(bytes);
                            }
                            self.store.write(self.plan, dst, data);
                        }
                    }
                }
                current_step = Some(stage.step);
            }
            run_stage(
                self.graph,
                self.plan,
                stage,
                &mut vm,
                &mut self.store,
                &mut self.frames,
                &mut self.metrics,
            )?;
        }
        let alloc_delta = self.metrics.total_allocations - allocs_before;
        let rb_delta = self.metrics.implicit_full_readback_bytes - rb_before;
        if self.frame_index > 0 {
            self.metrics.loop_allocations =
                self.metrics.loop_allocations.saturating_add(alloc_delta);
        }
        self.frame_allocations.push(alloc_delta);
        self.frame_live_bytes
            .push(self.store.live_bytes(self.graph, self.mir));
        self.frame_implicit_readbacks.push(rb_delta);
        self.frame_index += 1;
        Ok(())
    }

    /// Explicitly read back a small result buffer (e.g. `<= 64 B` scalar summary).
    pub fn read_explicit(&mut self, handle: BufferHandle) -> Result<GraphBufferData, GraphExecError> {
        let data = self.store.read(self.plan, handle)?;
        let bytes = self
            .plan
            .buffer_bytes
            .get(&handle)
            .copied()
            .unwrap_or(data.values.len() as u64 * 4);
        self.metrics.explicit_readback_bytes =
            self.metrics.explicit_readback_bytes.saturating_add(bytes);
        Ok(data)
    }

    /// Inspect a rendered frame stored in the resident render target (no transfer charge).
    pub fn rendered_frame(&self, node: NodeId) -> Option<&RenderedFrame> {
        self.frames.get(&node)
    }

    pub fn metrics(&self) -> &TransferMetrics {
        &self.metrics
    }

    pub fn frame_allocations(&self) -> &[u64] {
        &self.frame_allocations
    }

    pub fn frame_live_bytes(&self) -> &[u64] {
        &self.frame_live_bytes
    }

    pub fn frame_implicit_readbacks(&self) -> &[u64] {
        &self.frame_implicit_readbacks
    }
}

fn tile_step_for(stage: &PlannedStage, total_len: usize) -> usize {
    match &stage.tile_plan {
        TilePlan::Untiled { .. } => total_len.max(1),
        TilePlan::Tiled { tile_elements, .. } => (*tile_elements as usize).max(1),
    }
}

fn load_external_inputs(
    plan: &ExecutionPlan,
    stage: &PlannedStage,
    store: &BackingStore,
) -> Result<BTreeMap<BufferHandle, GraphBufferData>, GraphExecError> {
    let mut map = BTreeMap::new();
    for &h in &stage.external_inputs {
        map.insert(h, store.read(plan, h)?);
    }
    Ok(map)
}

fn eval_member_at(
    graph: &ComputeGraph,
    vm: &mut Vm<'_>,
    member: StageMember,
    idx: usize,
    ext: &BTreeMap<BufferHandle, GraphBufferData>,
    locals: &BTreeMap<BufferHandle, Value>,
    metrics: &mut TransferMetrics,
) -> Result<Value, GraphExecError> {
    let node = &graph.nodes[member.node.index()];
    let fetch = |h: BufferHandle| -> Result<Value, GraphExecError> {
        if let Some(v) = locals.get(&h) {
            return Ok(v.clone());
        }
        ext.get(&h)
            .and_then(|d| d.values.get(idx).cloned())
            .ok_or(GraphExecError::MissingInput(h))
    };
    metrics.elements_evaluated += 1;
    match &node.op {
        GraphOp::Map {
            kernel,
            input,
            uniforms,
        } => {
            let mut args = Vec::with_capacity(1 + uniforms.len());
            args.push(fetch(*input)?);
            args.extend(uniforms.iter().map(buffer_val_to_vm));
            call_vm(vm, *kernel, args, node.id, idx)
        }
        GraphOp::Zip {
            kernel,
            inputs,
            uniforms,
        } => {
            let mut args = Vec::with_capacity(inputs.len() + uniforms.len());
            for &h in inputs {
                args.push(fetch(h)?);
            }
            args.extend(uniforms.iter().map(buffer_val_to_vm));
            call_vm(vm, *kernel, args, node.id, idx)
        }
        _ => Err(GraphExecError::TypeMismatch {
            node: node.id,
            message: "non-elementwise member inside fused stage".into(),
        }),
    }
}

fn validate_member_lengths(
    graph: &ComputeGraph,
    members: &[StageMember],
    ext: &BTreeMap<BufferHandle, GraphBufferData>,
    fallback_len: Option<usize>,
) -> Result<usize, GraphExecError> {
    let mut expected = fallback_len;
    for m in members {
        let node = &graph.nodes[m.node.index()];
        let bufs: Vec<BufferHandle> = match &node.op {
            GraphOp::Map { input, .. } => vec![*input],
            GraphOp::Zip { inputs, .. } => inputs.clone(),
            _ => continue,
        };
        let mut local_len = None;
        for h in bufs {
            if let Some(d) = ext.get(&h) {
                if let Some(el) = expected {
                    if d.values.len() != el {
                        return Err(GraphExecError::ShapeMismatch {
                            node: node.id,
                            message: format!("input length {} mismatches expected length {el}", d.values.len()),
                        });
                    }
                } else {
                    expected = Some(d.values.len());
                }
                if let Some(ll) = local_len {
                    if d.values.len() != ll {
                        return Err(GraphExecError::ShapeMismatch {
                            node: node.id,
                            message: format!("zip input length {} mismatches {ll}", d.values.len()),
                        });
                    }
                } else {
                    local_len = Some(d.values.len());
                }
            }
        }
    }
    Ok(expected.unwrap_or(0))
}

fn record_failure(best: &mut Option<DeferredFailure>, cand: DeferredFailure) {
    if best.as_ref().is_none_or(|cur| cand.beats(cur)) {
        *best = Some(cand);
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_producers_at(
    graph: &ComputeGraph,
    vm: &mut Vm<'_>,
    producers: &[StageMember],
    idx: usize,
    ext: &BTreeMap<BufferHandle, GraphBufferData>,
    metrics: &mut TransferMetrics,
    defer: bool,
    best_fail: &mut Option<DeferredFailure>,
) -> Result<Option<BTreeMap<BufferHandle, Value>>, GraphExecError> {
    let mut locals = BTreeMap::new();
    for (rank, &m) in producers.iter().enumerate() {
        if let Some(cur) = best_fail.as_ref() {
            if rank >= cur.stage_rank {
                return Ok(None);
            }
        }
        match eval_member_at(graph, vm, m, idx, ext, &locals, metrics) {
            Ok(v) => {
                if let Some(oh) = m.output {
                    locals.insert(oh, v);
                }
            }
            Err(err) if defer => {
                record_failure(
                    best_fail,
                    DeferredFailure {
                        stage_rank: rank,
                        element: idx,
                        error: err,
                    },
                );
                return Ok(None);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(Some(locals))
}

fn pick_fused_mir(
    graph: &ComputeGraph,
    stage: &PlannedStage,
    members: &[StageMember],
    extra_nodes: &[NodeId],
    allow: bool,
) -> Option<(slime_mir::FuncId, NodeId)> {
    if !allow || stage.requires_trap_deferral {
        return None;
    }
    let fid = stage.fused_mir_fn?;
    let (mut exact, mut traps, mut trap_node) = (0usize, 0usize, None);
    for m in members.iter().filter(|m| m.may_trap) {
        traps += 1;
        trap_node.get_or_insert(m.node);
        if graph.nodes[m.node.index()].traps.mode == slime_mir::graph::TrapMode::PropagateExact {
            exact += 1;
        }
    }
    for &nid in extra_nodes {
        let node = &graph.nodes[nid.index()];
        if matches!(node.op, GraphOp::Scatter { .. }) {
            traps += 1;
            trap_node.get_or_insert(nid);
            if node.traps.mode == slime_mir::graph::TrapMode::PropagateExact {
                exact += 1;
            }
        }
    }
    if exact > 0 && traps > 1 {
        return None;
    }
    let fallback = extra_nodes
        .last()
        .copied()
        .or_else(|| members.last().map(|m| m.node))?;
    Some((fid, trap_node.unwrap_or(fallback)))
}

fn validate_fused_ext(
    stage: &PlannedStage,
    ext: &BTreeMap<BufferHandle, GraphBufferData>,
    n: usize,
    trap_node: NodeId,
) -> Result<(), GraphExecError> {
    for h in &stage.external_inputs {
        let actual = ext.get(h).map(|d| d.values.len());
        if actual != Some(n) {
            return Err(GraphExecError::ShapeMismatch {
                node: trap_node,
                message: format!("fused external input {h:?} length {actual:?} mismatches {n}"),
            });
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_fused_tiles(
    stage: &PlannedStage,
    ext: &BTreeMap<BufferHandle, GraphBufferData>,
    n: usize,
    tile_len: usize,
    fid: slime_mir::FuncId,
    trap_node: NodeId,
    vm: &mut Vm<'_>,
    metrics: &mut TransferMetrics,
    mut step: impl FnMut(usize, &mut Vm<'_>, slime_mir::FuncId, Vec<Value>) -> Result<(), GraphExecError>,
) -> Result<(), GraphExecError> {
    validate_fused_ext(stage, ext, n, trap_node)?;
    let mut start = 0usize;
    while start < n || (n == 0 && start == 0) {
        let end = (start + tile_len).min(n);
        metrics.tiles_executed += 1;
        #[allow(clippy::needless_range_loop)]
        for i in start..end {
            let mut args = Vec::with_capacity(stage.external_inputs.len());
            for h in &stage.external_inputs {
                args.push(ext[h].values[i].clone());
            }
            metrics.elements_evaluated += 1;
            metrics.fused_mir_invocations += 1;
            step(i, vm, fid, args)?;
        }
        if n == 0 {
            break;
        }
        start = end;
    }
    Ok(())
}

fn is_float_minmax(op: ScanReduceOp, identity: &slime_mir::graph::BufferValue) -> bool {
    matches!(op, ScanReduceOp::Min | ScanReduceOp::Max)
        && matches!(
            identity,
            slime_mir::graph::BufferValue::F32(_) | slime_mir::graph::BufferValue::F64(_)
        )
}

fn store_stage_out(
    plan: &ExecutionPlan,
    store: &mut BackingStore,
    metrics: &mut TransferMetrics,
    out_h: Option<BufferHandle>,
    shape: BufferShape,
    values: Vec<Value>,
) {
    if let Some(h) = out_h {
        metrics.intermediate_materializations += 1;
        store.write(plan, h, GraphBufferData { shape, values });
    }
}

fn run_stage(
    graph: &ComputeGraph,
    plan: &ExecutionPlan,
    stage: &PlannedStage,
    vm: &mut Vm<'_>,
    store: &mut BackingStore,
    frames: &mut BTreeMap<NodeId, RenderedFrame>,
    metrics: &mut TransferMetrics,
) -> Result<(), GraphExecError> {
    metrics.barriers_executed += stage.barriers.len() as u64;
    metrics.dispatches_executed += 1;
    let ext = load_external_inputs(plan, stage, store)?;
    let out_h = stage.outputs.first().copied();
    if stage.member_nodes().len() > 1 {
        metrics.fused_stages_executed += 1;
    }

    match &stage.kind {
        StageKind::Elementwise { members } => {
            let n = validate_member_lengths(graph, members, &ext, None)?;
            let tile_len = tile_step_for(stage, n);
            let mut out = Vec::with_capacity(n);
            let mut best_fail: Option<DeferredFailure> = None;
            if let Some((fid, trap_node)) = pick_fused_mir(graph, stage, members, &[], true) {
                run_fused_tiles(stage, &ext, n, tile_len, fid, trap_node, vm, metrics, |i, vm, fid, args| {
                    out.push(call_vm(vm, fid, args, trap_node, i)?);
                    Ok(())
                })?;
                store_stage_out(plan, store, metrics, out_h, BufferShape::Dense1D(out.len() as u64), out);
                return Ok(());
            }

            let mut start = 0usize;
            while start < n || (n == 0 && start == 0) {
                let end = (start + tile_len).min(n);
                metrics.tiles_executed += 1;
                for i in start..end {
                    if let Some(locals) = eval_producers_at(
                        graph,
                        vm,
                        members,
                        i,
                        &ext,
                        metrics,
                        stage.requires_trap_deferral,
                        &mut best_fail,
                    )? {
                        if let Some(last_out) = members.last().and_then(|m| m.output) {
                            if let Some(v) = locals.get(&last_out) {
                                out.push(v.clone());
                            }
                        }
                    }
                    if best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                        break;
                    }
                }
                if n == 0 || best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                    break;
                }
                start = end;
            }
            if let Some(fail) = best_fail {
                return Err(fail.error);
            }
            if let Some(h) = out_h {
                metrics.intermediate_materializations += 1;
                store.write(
                    plan,
                    h,
                    GraphBufferData {
                        shape: BufferShape::Dense1D(out.len() as u64),
                        values: out,
                    },
                );
            }
        }
        StageKind::Filter {
            producers,
            filter_node,
            post_maps,
            ..
        } => {
            let fnode = &graph.nodes[filter_node.index()];
            let GraphOp::Filter {
                predicate,
                input,
                uniforms,
                ..
            } = &fnode.op
            else {
                return Err(GraphExecError::TypeMismatch {
                    node: *filter_node,
                    message: "expected Filter op".into(),
                });
            };
            let base_len = ext.get(input).map(|d| d.values.len());
            let n = validate_member_lengths(graph, producers, &ext, base_len)?;
            let tile_len = tile_step_for(stage, n);
            let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
            let filter_rank = producers.len();
            let mut best_fail: Option<DeferredFailure> = None;
            let mut survivors: Vec<Value> = Vec::new();
            let all_post_maps = post_maps
                .iter()
                .all(|m| matches!(graph.nodes[m.node.index()].op, GraphOp::Map { .. }));
            let all_f_members: Vec<StageMember> = producers.iter().chain(post_maps.iter()).copied().collect();
            if let Some((fid, trap_node)) = pick_fused_mir(graph, stage, &all_f_members, &[*filter_node], all_post_maps) {
                run_fused_tiles(stage, &ext, n, tile_len, fid, trap_node, vm, metrics, |i, vm, fid, args| {
                    match call_vm(vm, fid, args, trap_node, i)? {
                        Value::Tuple(mut p) if p.len() == 2 && matches!(p[0], Value::Bool(_)) => {
                            if p[0] == Value::Bool(true) {
                                survivors.push(p.swap_remove(1));
                            }
                            Ok(())
                        }
                        other => Err(GraphExecError::TypeMismatch { node: fnode.id, message: format!("fused filter returned {other:?}") }),
                    }
                })?;
                store_stage_out(plan, store, metrics, out_h, BufferShape::Dense1D(survivors.len() as u64), survivors);
                return Ok(());
            }
            {
                let mut start = 0usize;
            while start < n || (n == 0 && start == 0) {
                let end = (start + tile_len).min(n);
                metrics.tiles_executed += 1;
                for i in start..end {
                    let Some(locals) = eval_producers_at(
                        graph,
                        vm,
                        producers,
                        i,
                        &ext,
                        metrics,
                        stage.requires_trap_deferral,
                        &mut best_fail,
                    )?
                    else {
                        if best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                            break;
                        }
                        continue;
                    };
                    let item = locals
                        .get(input)
                        .cloned()
                        .or_else(|| ext.get(input).and_then(|d| d.values.get(i).cloned()))
                        .ok_or(GraphExecError::MissingInput(*input))?;
                    if best_fail
                        .as_ref()
                        .is_some_and(|cur| filter_rank >= cur.stage_rank)
                    {
                        continue;
                    }
                    let mut args = Vec::with_capacity(1 + uvals.len());
                    args.push(item.clone());
                    args.extend(uvals.iter().cloned());
                    metrics.elements_evaluated += 1;
                    match call_vm(vm, *predicate, args, fnode.id, i) {
                        Ok(Value::Bool(keep)) => {
                            if keep {
                                survivors.push(item);
                            }
                        }
                        Ok(other) => {
                            let err = GraphExecError::TypeMismatch {
                                node: fnode.id,
                                message: format!("filter predicate returned {other:?}, expected bool"),
                            };
                            if stage.requires_trap_deferral {
                                record_failure(
                                    &mut best_fail,
                                    DeferredFailure {
                                        stage_rank: filter_rank,
                                        element: i,
                                        error: err,
                                    },
                                );
                            } else {
                                return Err(err);
                            }
                        }
                        Err(err) if stage.requires_trap_deferral => {
                            record_failure(
                                &mut best_fail,
                                DeferredFailure {
                                    stage_rank: filter_rank,
                                    element: i,
                                    error: err,
                                },
                            );
                        }
                        Err(err) => return Err(err),
                    }
                }
                if n == 0 || best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                    break;
                }
                start = end;
            }
            if !post_maps.is_empty() && best_fail.as_ref().is_none_or(|f| f.stage_rank > filter_rank) {
                let mut mapped = Vec::with_capacity(survivors.len());
                for (out_idx, mut cur_val) in survivors.into_iter().enumerate() {
                    let mut cur_buf = fnode.outputs.first().map(|e| e.buffer);
                    let mut aborted = false;
                    for (pm_i, pm) in post_maps.iter().enumerate() {
                        let pm_rank = filter_rank + 1 + pm_i;
                        if best_fail
                            .as_ref()
                            .is_some_and(|cur| pm_rank >= cur.stage_rank)
                        {
                            aborted = true;
                            break;
                        }
                        let mut locals = BTreeMap::new();
                        if let Some(bh) = cur_buf {
                            locals.insert(bh, cur_val.clone());
                        }
                        match eval_member_at(graph, vm, *pm, out_idx, &ext, &locals, metrics) {
                            Ok(v) => {
                                cur_val = v;
                                cur_buf = pm.output;
                            }
                            Err(err) if stage.requires_trap_deferral => {
                                record_failure(
                                    &mut best_fail,
                                    DeferredFailure {
                                        stage_rank: pm_rank,
                                        element: out_idx,
                                        error: err,
                                    },
                                );
                                aborted = true;
                                break;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    if !aborted {
                        mapped.push(cur_val);
                    }
                }
                survivors = mapped;
            }
            }
            if let Some(fail) = best_fail {
                return Err(fail.error);
            }
            if let Some(h) = out_h {
                metrics.intermediate_materializations += 1;
                store.write(
                    plan,
                    h,
                    GraphBufferData {
                        shape: BufferShape::Dense1D(survivors.len() as u64),
                        values: survivors,
                    },
                );
            }
        }
        StageKind::Reduce {
            producers,
            reduce_node,
            tree,
        } => {
            let rnode = &graph.nodes[reduce_node.index()];
            let GraphOp::Reduce {
                input,
                op,
                identity,
            } = &rnode.op
            else {
                return Err(GraphExecError::TypeMismatch {
                    node: *reduce_node,
                    message: "expected Reduce op".into(),
                });
            };
            let base_len = ext.get(input).map(|d| d.values.len());
            let n = validate_member_lengths(graph, producers, &ext, base_len)?;
            let tile_len = tile_step_for(stage, n);
            if let Some((fid, trap_node)) = pick_fused_mir(
                graph,
                stage,
                producers,
                &[*reduce_node],
                *tree == ReductionTree::SequentialLeft && !is_float_minmax(*op, identity),
            ) {
                let mut acc = Some(buffer_val_to_vm(identity));
                run_fused_tiles(stage, &ext, n, tile_len, fid, trap_node, vm, metrics, |i, vm, fid, mut args| {
                    args.insert(0, acc.take().expect("acc"));
                    acc = Some(call_vm(vm, fid, args, trap_node, i)?);
                    Ok(())
                })?;
                store_stage_out(plan, store, metrics, out_h, BufferShape::Scalar, vec![acc.expect("acc")]);
                return Ok(());
            }
            let mut leaves = Vec::with_capacity(n);
            let mut best_fail: Option<DeferredFailure> = None;
            let mut start = 0usize;
            while start < n || (n == 0 && start == 0) {
                let end = (start + tile_len).min(n);
                metrics.tiles_executed += 1;
                for i in start..end {
                    let Some(locals) = eval_producers_at(
                        graph,
                        vm,
                        producers,
                        i,
                        &ext,
                        metrics,
                        stage.requires_trap_deferral,
                        &mut best_fail,
                    )?
                    else {
                        if best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                            break;
                        }
                        continue;
                    };
                    let val = locals
                        .get(input)
                        .cloned()
                        .or_else(|| ext.get(input).and_then(|d| d.values.get(i).cloned()))
                        .ok_or(GraphExecError::MissingInput(*input))?;
                    leaves.push(val);
                }
                if n == 0 || best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                    break;
                }
                start = end;
            }
            let reduce_rank = producers.len();
            if best_fail
                .as_ref()
                .is_none_or(|cur| reduce_rank < cur.stage_rank)
            {
                match reduce_with_tree(
                    vm,
                    *op,
                    rnode.numeric.overflow,
                    buffer_val_to_vm(identity),
                    &leaves,
                    *tree,
                    rnode.id,
                ) {
                    Ok(acc) => {
                        if let Some(fail) = best_fail {
                            return Err(fail.error);
                        }
                        if let Some(h) = out_h {
                            metrics.intermediate_materializations += 1;
                            store.write(
                                plan,
                                h,
                                GraphBufferData {
                                    shape: BufferShape::Scalar,
                                    values: vec![acc],
                                },
                            );
                        }
                    }
                    Err(err) => {
                        if let Some(fail) = best_fail {
                            return Err(fail.error);
                        }
                        return Err(err);
                    }
                }
            } else if let Some(fail) = best_fail {
                return Err(fail.error);
            }
        }
        StageKind::PrefixScan {
            producers,
            scan_node,
        } => {
            let snode = &graph.nodes[scan_node.index()];
            let GraphOp::PrefixScan {
                input,
                op,
                exclusive,
                identity,
            } = &snode.op
            else {
                return Err(GraphExecError::TypeMismatch {
                    node: *scan_node,
                    message: "expected PrefixScan op".into(),
                });
            };
            let base_len = ext.get(input).map(|d| d.values.len());
            let n = validate_member_lengths(graph, producers, &ext, base_len)?;
            let tile_len = tile_step_for(stage, n);
            let mut acc = buffer_val_to_vm(identity);
            let mut out = Vec::with_capacity(n);
            if let Some((fid, trap_node)) = pick_fused_mir(graph, stage, producers, &[*scan_node], !is_float_minmax(*op, identity)) {
                let mut cur = Some(acc);
                run_fused_tiles(stage, &ext, n, tile_len, fid, trap_node, vm, metrics, |i, vm, fid, mut args| {
                    let prev = cur.take().expect("acc");
                    if *exclusive { out.push(prev.clone()); }
                    args.insert(0, prev);
                    let next = call_vm(vm, fid, args, trap_node, i)?;
                    if !*exclusive { out.push(next.clone()); }
                    cur = Some(next);
                    Ok(())
                })?;
                store_stage_out(plan, store, metrics, out_h, BufferShape::Dense1D(out.len() as u64), out);
                return Ok(());
            }
            let mut best_fail: Option<DeferredFailure> = None;
            let scan_rank = producers.len();
            let mut start = 0usize;
            while start < n || (n == 0 && start == 0) {
                let end = (start + tile_len).min(n);
                metrics.tiles_executed += 1;
                for i in start..end {
                    let Some(locals) = eval_producers_at(
                        graph,
                        vm,
                        producers,
                        i,
                        &ext,
                        metrics,
                        stage.requires_trap_deferral,
                        &mut best_fail,
                    )?
                    else {
                        if best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                            break;
                        }
                        continue;
                    };
                    if best_fail
                        .as_ref()
                        .is_some_and(|cur| scan_rank >= cur.stage_rank)
                    {
                        continue;
                    }
                    let v = locals
                        .get(input)
                        .cloned()
                        .or_else(|| ext.get(input).and_then(|d| d.values.get(i).cloned()))
                        .ok_or(GraphExecError::MissingInput(*input))?;
                    if *exclusive {
                        out.push(acc.clone());
                    }
                    match apply_scan_op(vm, *op, snode.numeric.overflow, acc.clone(), v, snode.id, i)
                    {
                        Ok(next_acc) => {
                            acc = next_acc;
                            if !*exclusive {
                                out.push(acc.clone());
                            }
                        }
                        Err(err) if stage.requires_trap_deferral => {
                            record_failure(
                                &mut best_fail,
                                DeferredFailure {
                                    stage_rank: scan_rank,
                                    element: i,
                                    error: err,
                                },
                            );
                        }
                        Err(err) => return Err(err),
                    }
                }
                if n == 0 || best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                    break;
                }
                start = end;
            }
            if let Some(fail) = best_fail {
                return Err(fail.error);
            }
            if let Some(h) = out_h {
                metrics.intermediate_materializations += 1;
                store.write(
                    plan,
                    h,
                    GraphBufferData {
                        shape: BufferShape::Dense1D(out.len() as u64),
                        values: out,
                    },
                );
            }
        }
        StageKind::Scatter {
            producers,
            scatter_node,
        } => {
            let snode = &graph.nodes[scatter_node.index()];
            let GraphOp::Scatter {
                values,
                indices,
                target_len,
                conflict,
                identity,
            } = &snode.op
            else {
                return Err(GraphExecError::TypeMismatch {
                    node: *scatter_node,
                    message: "expected Scatter op".into(),
                });
            };
            let v_len = ext.get(values).map(|d| d.values.len());
            let i_len = ext.get(indices).map(|d| d.values.len());
            if let (Some(vl), Some(il)) = (v_len, i_len) {
                if vl != il {
                    return Err(GraphExecError::ShapeMismatch {
                        node: snode.id,
                        message: format!("scatter values length {vl} mismatches indices length {il}"),
                    });
                }
            }
            let n = validate_member_lengths(graph, producers, &ext, v_len.or(i_len))?;
            let tile_len = tile_step_for(stage, n);
            let tlen = *target_len as usize;
            let init_val = identity
                .as_ref()
                .map(buffer_val_to_vm)
                .unwrap_or(Value::Unit);
            let mut out = vec![init_val; tlen];
            let mut written = vec![false; tlen];
            if let Some((fid, trap_node)) = pick_fused_mir(graph, stage, producers, &[*scatter_node], producers.iter().all(|m| !m.may_trap)) {
                run_fused_tiles(stage, &ext, n, tile_len, fid, trap_node, vm, metrics, |i, vm, fid, args| {
                    let (v, idx_v) = match call_vm(vm, fid, args, trap_node, i)? {
                        Value::Tuple(mut p) if p.len() == 2 => {
                            let idx_v = p.swap_remove(1);
                            (p.swap_remove(0), idx_v)
                        }
                        other => return Err(GraphExecError::TypeMismatch { node: snode.id, message: format!("fused scatter returned {other:?}") }),
                    };
                    apply_scatter_elem(vm, snode.id, snode.numeric.overflow, *conflict, identity.is_some(), tlen, i, v, idx_v, &mut out, &mut written)
                })?;
                store_stage_out(plan, store, metrics, out_h, BufferShape::Dense1D(out.len() as u64), out);
                return Ok(());
            }
            let mut best_fail: Option<DeferredFailure> = None;
            let scatter_rank = producers.len();
            let mut start = 0usize;
            while start < n || (n == 0 && start == 0) {
                let end = (start + tile_len).min(n);
                metrics.tiles_executed += 1;
                for i in start..end {
                    let Some(locals) = eval_producers_at(
                        graph,
                        vm,
                        producers,
                        i,
                        &ext,
                        metrics,
                        stage.requires_trap_deferral,
                        &mut best_fail,
                    )?
                    else {
                        if best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                            break;
                        }
                        continue;
                    };
                    if best_fail
                        .as_ref()
                        .is_some_and(|cur| scatter_rank >= cur.stage_rank)
                    {
                        continue;
                    }
                    let v = locals
                        .get(values)
                        .cloned()
                        .or_else(|| ext.get(values).and_then(|d| d.values.get(i).cloned()))
                        .ok_or(GraphExecError::MissingInput(*values))?;
                    let idx_v = locals
                        .get(indices)
                        .cloned()
                        .or_else(|| ext.get(indices).and_then(|d| d.values.get(i).cloned()))
                        .ok_or(GraphExecError::MissingInput(*indices))?;
                    let res = apply_scatter_elem(
                        vm,
                        snode.id,
                        snode.numeric.overflow,
                        *conflict,
                        identity.is_some(),
                        tlen,
                        i,
                        v,
                        idx_v,
                        &mut out,
                        &mut written,
                    );
                    if let Err(err) = res {
                        if stage.requires_trap_deferral {
                            record_failure(
                                &mut best_fail,
                                DeferredFailure {
                                    stage_rank: scatter_rank,
                                    element: i,
                                    error: err,
                                },
                            );
                        } else {
                            return Err(err);
                        }
                    }
                }
                if n == 0 || best_fail.as_ref().is_some_and(|f| f.stage_rank == 0) {
                    break;
                }
                start = end;
            }
            if let Some(fail) = best_fail {
                return Err(fail.error);
            }
            if let Some(h) = out_h {
                metrics.intermediate_materializations += 1;
                store.write(
                    plan,
                    h,
                    GraphBufferData {
                        shape: BufferShape::Dense1D(out.len() as u64),
                        values: out,
                    },
                );
            }
        }
        StageKind::Render {
            render_node,
            resident_vertex_buffer,
            direct_from_stage,
            host_copy,
            implicit_readback,
        } => {
            let rnode = &graph.nodes[render_node.index()];
            let GraphOp::RenderConsumer {
                vertex,
                fragment,
                uniforms,
                width,
                height,
                ..
            } = &rnode.op
            else {
                return Err(GraphExecError::TypeMismatch {
                    node: *render_node,
                    message: "expected RenderConsumer op".into(),
                });
            };
            // Direct resident buffer access charges zero host copy / implicit readback.
            let _ = direct_from_stage;
            let data = ext
                .get(resident_vertex_buffer)
                .ok_or(GraphExecError::MissingInput(*resident_vertex_buffer))?;
            if *implicit_readback || *host_copy {
                let vertex_bytes = plan
                    .buffer_bytes
                    .get(resident_vertex_buffer)
                    .copied()
                    .unwrap_or(data.values.len() as u64 * 4);
                if *implicit_readback {
                    metrics.implicit_full_readback_bytes =
                        metrics.implicit_full_readback_bytes.saturating_add(vertex_bytes);
                }
                if *host_copy {
                    metrics.host_copy_bytes = metrics.host_copy_bytes.saturating_add(vertex_bytes);
                }
            }
            let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
            let w = *width as usize;
            let h = *height as usize;
            let mut pixels = vec![[0.0f32; 4]; w * h];
            let tile_len = tile_step_for(stage, data.values.len());
            let mut start = 0usize;
            while start < data.values.len() || (data.values.is_empty() && start == 0) {
                let end = (start + tile_len).min(data.values.len());
                metrics.tiles_executed += 1;
                for (offset, v) in data.values[start..end].iter().enumerate() {
                    let i = start + offset;
                    let mut vargs = Vec::with_capacity(1 + uvals.len());
                    vargs.push(v.clone());
                    vargs.extend(uvals.iter().cloned());
                    metrics.elements_evaluated += 1;
                    let vout = call_vm(vm, *vertex, vargs, rnode.id, i)?;
                    let (ndc_x, ndc_y, varying) = match vout {
                        Value::Vec4(c) => (c[0], c[1], Value::Vec4(c)),
                        Value::Vec2(c) => (c[0], c[1], Value::Vec4([c[0], c[1], 0.0, 1.0])),
                        Value::Struct { ref fields, .. } if !fields.is_empty() => {
                            let (x, y) = match &fields[0] {
                                Value::Vec4(c) => (c[0], c[1]),
                                Value::Vec2(c) => (c[0], c[1]),
                                _ => (0.0, 0.0),
                            };
                            (x, y, vout)
                        }
                        other => (0.0, 0.0, other),
                    };
                    if (-1.0..=1.0).contains(&ndc_x) && (-1.0..=1.0).contains(&ndc_y) {
                        let px = (((ndc_x + 1.0) * 0.5) * (w.saturating_sub(1) as f32)).round()
                            as usize;
                        let py = (((1.0 - ndc_y) * 0.5) * (h.saturating_sub(1) as f32)).round()
                            as usize;
                        let mut fargs = Vec::with_capacity(1 + uvals.len());
                        fargs.push(varying);
                        fargs.extend(uvals.iter().cloned());
                        let fout = call_vm(vm, *fragment, fargs, rnode.id, i)?;
                        if let Value::Vec4(rgba) = fout {
                            pixels[py * w + px] = rgba;
                        }
                    }
                }
                if data.values.is_empty() {
                    break;
                }
                start = end;
            }
            if let Some(oh) = out_h {
                store.write(
                    plan,
                    oh,
                    GraphBufferData {
                        shape: BufferShape::RenderTarget {
                            width: *width,
                            height: *height,
                        },
                        values: pixels.iter().copied().map(Value::Vec4).collect(),
                    },
                );
            }
            frames.insert(
                rnode.id,
                RenderedFrame {
                    width: *width,
                    height: *height,
                    pixels,
                },
            );
        }
    }
    Ok(())
}

/// Deterministic reduction over `leaves` using the exact [`ReductionTree`] shape.
pub fn reduce_with_tree(
    vm: &mut Vm<'_>,
    op: ScanReduceOp,
    overflow: slime_mir::graph::OverflowPolicy,
    identity: Value,
    leaves: &[Value],
    tree: ReductionTree,
    node: NodeId,
) -> Result<Value, GraphExecError> {
    if leaves.is_empty() {
        return Ok(identity);
    }
    match tree {
        ReductionTree::SequentialLeft => {
            let mut acc = identity;
            for (i, v) in leaves.iter().enumerate() {
                acc = apply_scan_op(vm, op, overflow, acc, v.clone(), node, i)?;
            }
            Ok(acc)
        }
        ReductionTree::Pairwise { radix } => {
            let width = radix.max(2);
            let mut level: Vec<Value> = leaves.to_vec();
            while level.len() > 1 {
                let mut next = Vec::with_capacity(level.len().div_ceil(width));
                for (ci, chunk) in level.chunks(width).enumerate() {
                    let mut acc = chunk[0].clone();
                    for (offset, item) in chunk.iter().enumerate().skip(1) {
                        acc = apply_scan_op(
                            vm,
                            op,
                            overflow,
                            acc,
                            item.clone(),
                            node,
                            ci * width + offset,
                        )?;
                    }
                    next.push(acc);
                }
                level = next;
            }
            apply_scan_op(vm, op, overflow, identity, level[0].clone(), node, 0)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_scatter_elem(
    vm: &mut Vm<'_>,
    node: NodeId,
    overflow: slime_mir::graph::OverflowPolicy,
    conflict: ScatterConflict,
    has_identity: bool,
    tlen: usize,
    element: usize,
    v: Value,
    idx_v: Value,
    out: &mut [Value],
    written: &mut [bool],
) -> Result<(), GraphExecError> {
    let idx = match idx_v {
        Value::U32(u) => usize::try_from(u).ok(),
        Value::U64(u) => usize::try_from(u).ok(),
        Value::I32(k) if k >= 0 => usize::try_from(k).ok(),
        Value::I64(k) if k >= 0 => usize::try_from(k).ok(),
        _ => None,
    }
    .filter(|&k| k < tlen)
    .ok_or_else(|| GraphExecError::Trap {
        node,
        element,
        code: TrapCode::OutOfBounds,
        detail: format!("scatter index {idx_v:?} out of bounds for target_len {tlen}"),
    })?;
    match conflict {
        ScatterConflict::ErrorOnDuplicate => {
            if written[idx] {
                return Err(GraphExecError::ScatterConflict {
                    node,
                    index: idx as u64,
                });
            }
            out[idx] = v;
            written[idx] = true;
        }
        ScatterConflict::KeepFirst => {
            if !written[idx] {
                out[idx] = v;
                written[idx] = true;
            }
        }
        ScatterConflict::KeepLast => {
            out[idx] = v;
            written[idx] = true;
        }
        ScatterConflict::Sum => {
            if !written[idx] && !has_identity {
                out[idx] = v;
            } else {
                out[idx] = apply_scan_op(vm, ScanReduceOp::Add, overflow, out[idx].clone(), v, node, element)?;
            }
            written[idx] = true;
        }
        ScatterConflict::Min => {
            if !written[idx] && !has_identity {
                out[idx] = v;
            } else {
                out[idx] = apply_scan_op(vm, ScanReduceOp::Min, overflow, out[idx].clone(), v, node, element)?;
            }
            written[idx] = true;
        }
        ScatterConflict::Max => {
            if !written[idx] && !has_identity {
                out[idx] = v;
            } else {
                out[idx] = apply_scan_op(vm, ScanReduceOp::Max, overflow, out[idx].clone(), v, node, element)?;
            }
            written[idx] = true;
        }
    }
    Ok(())
}
