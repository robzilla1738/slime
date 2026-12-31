//! Tiling, sharding, liveness-based scratch coloring, and barrier emission for compute graphs.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::ir::Module;
use crate::types::Type;

use super::plan::{
    compute_stage_reach, op_input_handles, DirectRenderBinding, ExecutionLimits, GroupState,
    PlanOptions, PlannedStage, ResidentBufferRole, ScratchAssignment, ScratchPlan, ScratchSlot,
    ScratchSlotId, StageBarrier, StageBarrierKind, StageId, StageKind, TilePlan, DeviceShard,
};
use super::{
    BufferDecl, BufferHandle, BufferLifetime, BufferShape, ComputeGraph, GraphDiagnostic, GraphOp,
    NodeId, TrapMode,
};

fn elem_bytes(module: &Module, ty: &Type) -> u64 {
    crate::layout::type_size_align(module, ty, crate::types::LayoutRule::Std430)
        .map_or(4, |(sz, _)| u64::from(sz.max(1)))
}

fn decl_bytes(
    decl: &BufferDecl,
    module: &Module,
    max_chunk: Option<u64>,
) -> Option<u64> {
    if let Some(cap) = decl.byte_capacity {
        return Some(cap);
    }
    let eb = elem_bytes(module, &decl.elem_ty);
    let count = decl.shape.element_count().or(max_chunk).unwrap_or(1);
    count.checked_mul(eb)
}

pub(super) fn compute_buffer_bytes(
    graph: &ComputeGraph,
    module: &Module,
    limits: &ExecutionLimits,
    diags: &mut Vec<GraphDiagnostic>,
) -> BTreeMap<BufferHandle, u64> {
    let mut handles = BTreeSet::new();
    handles.extend(graph.external_inputs.iter().copied());
    handles.extend(graph.final_outputs.iter().copied());
    for sb in &graph.step_boundaries {
        for &(s, d) in &sb.carried {
            handles.insert(s);
            handles.insert(d);
        }
    }
    for node in &graph.nodes {
        for e in node.inputs.iter().chain(&node.outputs) {
            handles.insert(e.buffer);
        }
        for h in op_input_handles(&node.op) {
            handles.insert(h);
        }
    }
    let mut out = BTreeMap::new();
    for h in handles {
        let Some(decl) = graph.buffer(h.id) else {
            continue;
        };
        match decl_bytes(decl, module, graph.max_chunk_elements) {
            Some(bytes) => {
                out.insert(h, bytes);
            }
            None => {
                diags.push(GraphDiagnostic {
                    code: "E_GRAPH_CAPACITY",
                    message: format!("buffer `{}` byte size overflows u64", decl.name),
                    span: decl.span,
                    node: None,
                    missing_feature: Some("max_buffer_bytes"),
                    origin_package: None,
                });
            }
        }
        if let Some(&b) = out.get(&h) {
            if b > limits.max_buffer_bytes
                && matches!(decl.shape, BufferShape::RenderTarget { .. })
            {
                diags.push(GraphDiagnostic {
                    code: "E_GRAPH_CAPACITY",
                    message: format!(
                        "render target `{}` ({b} B) exceeds device max_buffer_bytes {}",
                        decl.name, limits.max_buffer_bytes
                    ),
                    span: decl.span,
                    node: None,
                    missing_feature: Some("max_buffer_bytes"),
                    origin_package: None,
                });
            }
        }
    }
    out
}

pub(super) fn compute_tile_plan(
    graph: &ComputeGraph,
    module: &Module,
    group: &GroupState,
    limits: &ExecutionLimits,
    options: &PlanOptions,
    diags: &mut Vec<GraphDiagnostic>,
) -> TilePlan {
    let root = &graph.nodes[group.root_node.index()];
    let mut stream_per_elem = 0u64;
    let mut fixed_bytes = 0u64;
    for h in &group.external_inputs {
        if let Some(decl) = graph.buffer(h.id) {
            stream_per_elem = stream_per_elem.saturating_add(elem_bytes(module, &decl.elem_ty));
        }
    }
    for h in &group.outputs {
        if let Some(decl) = graph.buffer(h.id) {
            match &decl.shape {
                BufferShape::Scalar => {
                    fixed_bytes = fixed_bytes.saturating_add(elem_bytes(module, &decl.elem_ty));
                }
                BufferShape::RenderTarget { width, height } => {
                    let rt_bytes = u64::from(*width)
                        .checked_mul(u64::from(*height))
                        .and_then(|px| px.checked_mul(elem_bytes(module, &decl.elem_ty)));
                    match rt_bytes {
                        Some(b) => fixed_bytes = fixed_bytes.saturating_add(b),
                        None => diags.push(GraphDiagnostic {
                            code: "E_GRAPH_CAPACITY",
                            message: format!("render target `{}` bytes overflow u64", decl.name),
                            span: decl.span,
                            node: Some(group.root_node),
                            missing_feature: Some("max_working_set_bytes"),
                            origin_package: None,
                        }),
                    }
                }
                _ if matches!(root.op, GraphOp::Scatter { .. }) => {
                    let tb = decl
                        .shape
                        .element_count()
                        .and_then(|c| c.checked_mul(elem_bytes(module, &decl.elem_ty)));
                    match tb {
                        Some(b) if b > limits.max_buffer_bytes => diags.push(GraphDiagnostic {
                            code: "E_GRAPH_CAPACITY",
                            message: format!(
                                "scatter target `{}` ({b} B) exceeds max_buffer_bytes {}",
                                decl.name, limits.max_buffer_bytes
                            ),
                            span: root.span,
                            node: Some(root.id),
                            missing_feature: Some("max_buffer_bytes"),
                            origin_package: None,
                        }),
                        Some(b) => fixed_bytes = fixed_bytes.saturating_add(b),
                        None => diags.push(GraphDiagnostic {
                            code: "E_GRAPH_CAPACITY",
                            message: format!("scatter target `{}` bytes overflow u64", decl.name),
                            span: root.span,
                            node: Some(root.id),
                            missing_feature: Some("max_buffer_bytes"),
                            origin_package: None,
                        }),
                    }
                }
                _ => {
                    stream_per_elem =
                        stream_per_elem.saturating_add(elem_bytes(module, &decl.elem_ty));
                }
            }
        }
    }

    let total_elems = if matches!(root.op, GraphOp::Reduce { .. } | GraphOp::Scatter { .. } | GraphOp::RenderConsumer { .. }) {
        op_input_handles(&root.op)
            .first()
            .and_then(|h| graph.buffer(h.id))
            .and_then(|d| d.shape.element_count())
    } else {
        root.shape.element_count()
    };
    let est_ws = match total_elems {
        Some(n) => n
            .checked_mul(stream_per_elem)
            .and_then(|s| s.checked_add(fixed_bytes)),
        None => None,
    };
    let max_ws = limits.max_working_set_bytes;
    let per_elem = stream_per_elem.max(1);
    let avail_for_stream = max_ws.saturating_sub(fixed_bytes);
    if max_ws < fixed_bytes.saturating_add(stream_per_elem) && total_elems.unwrap_or(1) > 0 {
        diags.push(GraphDiagnostic {
            code: "E_GRAPH_CAPACITY",
            message: format!(
                "stage `{}` requires at least {} bytes working set, exceeding limit {max_ws}",
                root.name,
                fixed_bytes.saturating_add(stream_per_elem)
            ),
            span: root.span,
            node: Some(root.id),
            missing_feature: Some("max_working_set_bytes"),
            origin_package: None,
        });
        return TilePlan::Untiled {
            total_elements: total_elems,
            working_set_bytes: fixed_bytes.saturating_add(stream_per_elem),
        };
    }

    let chunk_cap = match graph.max_chunk_elements {
        Some(c) if c > 0 => c.min(limits.max_dispatch_elements.max(1)),
        _ => limits.max_dispatch_elements.max(1),
    };
    let ws_tile_cap = (avail_for_stream / per_elem).max(1);
    let needs_tiling = options.enable_tiling
        && match total_elems {
            Some(n) => n > chunk_cap || est_ws.is_none_or(|b| b > max_ws),
            None => true,
        };
    if !needs_tiling {
        let n = total_elems.unwrap_or(0);
        return TilePlan::Untiled {
            total_elements: total_elems,
            working_set_bytes: est_ws.unwrap_or(fixed_bytes.saturating_add(n.saturating_mul(stream_per_elem))),
        };
    }

    let raw_tile = ws_tile_cap.min(chunk_cap).max(1);
    let align = limits.tile_alignment.max(1);
    let tile_elements = if raw_tile >= align {
        (raw_tile / align) * align
    } else {
        raw_tile
    };
    let tile_count = total_elems.map(|n| if n == 0 { 1 } else { n.div_ceil(tile_elements) });
    let tile_ws = tile_elements
        .saturating_mul(stream_per_elem)
        .saturating_add(fixed_bytes);
    let streaming = est_ws.is_some_and(|b| b > max_ws);
    let shards = match (total_elems, tile_count) {
        (Some(n), Some(tc)) => build_shards(n, tc, tile_elements, options.device_count.max(1)),
        _ => Vec::new(),
    };
    TilePlan::Tiled {
        total_elements: total_elems,
        tile_elements,
        tile_count,
        working_set_bytes: tile_ws,
        streaming,
        shards,
    }
}

fn build_shards(
    total_elems: u64,
    tile_count: u64,
    tile_elements: u64,
    device_count: usize,
) -> Vec<DeviceShard> {
    let devs = device_count.max(1).min(tile_count.max(1) as usize);
    let base = tile_count / devs as u64;
    let rem = tile_count % devs as u64;
    let mut cursor = 0u64;
    let mut shards = Vec::with_capacity(devs);
    for d in 0..devs {
        let cnt = base + u64::from((d as u64) < rem);
        if cnt == 0 {
            continue;
        }
        let tile_end = cursor + cnt;
        let elem_start = cursor.saturating_mul(tile_elements).min(total_elems);
        let elem_end = tile_end.saturating_mul(tile_elements).min(total_elems);
        shards.push(DeviceShard {
            device_index: d,
            tile_start: cursor,
            tile_end,
            elem_start,
            elem_end,
        });
        cursor = tile_end;
    }
    shards
}

pub(super) fn count_trapping_members(graph: &ComputeGraph, kind: &StageKind, may_trap: &[bool]) -> usize {
    let traps = |nid: NodeId| {
        graph.nodes[nid.index()].traps.mode == TrapMode::PropagateExact && may_trap[nid.index()]
    };
    match kind {
        StageKind::Elementwise { members } => members.iter().filter(|m| traps(m.node)).count(),
        StageKind::Filter {
            producers,
            filter_node,
            post_maps,
            ..
        } => {
            producers.iter().filter(|m| traps(m.node)).count()
                + usize::from(traps(*filter_node))
                + post_maps.iter().filter(|m| traps(m.node)).count()
        }
        StageKind::Reduce {
            producers,
            reduce_node,
            ..
        } => producers.iter().filter(|m| traps(m.node)).count() + usize::from(traps(*reduce_node)),
        StageKind::PrefixScan {
            producers,
            scan_node,
        } => producers.iter().filter(|m| traps(m.node)).count() + usize::from(traps(*scan_node)),
        StageKind::Scatter {
            producers,
            scatter_node,
        } => producers.iter().filter(|m| traps(m.node)).count() + usize::from(traps(*scatter_node)),
        StageKind::Render { .. } => 0,
    }
}

fn align_up_u64(val: u64, align: u64) -> u64 {
    if align <= 1 {
        return val;
    }
    let rem = val % align;
    if rem == 0 {
        val
    } else {
        val.saturating_add(align - rem)
    }
}

fn is_scratch_candidate(
    graph: &ComputeGraph,
    h: BufferHandle,
    sb_sources: &BTreeSet<BufferHandle>,
    sb_dsts: &BTreeSet<BufferHandle>,
    direct_render_bufs: &BTreeSet<BufferHandle>,
) -> bool {
    let Some(decl) = graph.buffer(h.id) else {
        return false;
    };
    decl.lifetime == BufferLifetime::Transient
        && !graph.external_inputs.contains(&h)
        && !graph.final_outputs.contains(&h)
        && !sb_sources.contains(&h)
        && !sb_dsts.contains(&h)
        && !direct_render_bufs.contains(&h)
        && !matches!(decl.shape, BufferShape::RenderTarget { .. })
}

pub(super) fn compute_unfused_transient_bytes(
    graph: &ComputeGraph,
    sb_sources: &BTreeSet<BufferHandle>,
    sb_dsts: &BTreeSet<BufferHandle>,
    direct_render_bufs: &BTreeSet<BufferHandle>,
    buffer_bytes: &BTreeMap<BufferHandle, u64>,
    alignment: u64,
) -> u64 {
    buffer_bytes
        .iter()
        .filter(|(&h, _)| {
            is_scratch_candidate(graph, h, sb_sources, sb_dsts, direct_render_bufs)
        })
        .map(|(_, &b)| align_up_u64(b, alignment))
        .fold(0u64, u64::saturating_add)
}

pub(super) fn compute_reused_only_peak(
    graph: &ComputeGraph,
    order: &[NodeId],
    sb_sources: &BTreeSet<BufferHandle>,
    sb_dsts: &BTreeSet<BufferHandle>,
    direct_render_bufs: &BTreeSet<BufferHandle>,
    buffer_bytes: &BTreeMap<BufferHandle, u64>,
    alignment: u64,
) -> u64 {
    let mut intervals: BTreeMap<BufferHandle, (usize, usize)> = BTreeMap::new();
    for (idx, &nid) in order.iter().enumerate() {
        let node = &graph.nodes[nid.index()];
        for out in &node.outputs {
            if is_scratch_candidate(graph, out.buffer, sb_sources, sb_dsts, direct_render_bufs) {
                intervals
                    .entry(out.buffer)
                    .and_modify(|iv| iv.0 = iv.0.min(idx))
                    .or_insert((idx, idx));
            }
        }
        let mut ins: BTreeSet<BufferHandle> = node.inputs.iter().map(|e| e.buffer).collect();
        ins.extend(op_input_handles(&node.op));
        for h in ins {
            if is_scratch_candidate(graph, h, sb_sources, sb_dsts, direct_render_bufs) {
                intervals
                    .entry(h)
                    .and_modify(|iv| iv.1 = iv.1.max(idx))
                    .or_insert((idx, idx));
            }
        }
    }
    let slots = color_intervals(&intervals, &[], buffer_bytes, alignment, true);
    slots
        .iter()
        .map(|s| s.byte_size)
        .fold(0u64, u64::saturating_add)
}

fn color_intervals(
    intervals: &BTreeMap<BufferHandle, (usize, usize)>,
    stage_reach: &[HashSet<usize>],
    buffer_bytes: &BTreeMap<BufferHandle, u64>,
    alignment: u64,
    enable_reuse: bool,
) -> Vec<ScratchSlot> {
    let mut items: Vec<(u64, usize, usize, BufferHandle)> = intervals
        .iter()
        .map(|(&h, &(s, e))| (buffer_bytes.get(&h).copied().unwrap_or(0), s, e, h))
        .collect();
    // Largest buffers first, deterministic tie-break by lifetime start then handle.
    items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.3.cmp(&b.3)));

    let interferes = |s1: usize, e1: usize, s2: usize, e2: usize| -> bool {
        if s1 <= e2 && s2 <= e1 {
            return true;
        }
        if stage_reach.is_empty() {
            return false;
        }
        for a in s1..=e1 {
            for b in s2..=e2 {
                if a < stage_reach.len()
                    && b < stage_reach.len()
                    && !stage_reach[a].contains(&b)
                    && !stage_reach[b].contains(&a)
                {
                    return true;
                }
            }
        }
        false
    };

    type SlotEntry = (u64, Vec<(usize, usize)>, Vec<BufferHandle>);
    let mut slots: Vec<SlotEntry> = Vec::new();
    for (raw_bytes, start, end, handle) in items {
        let size = align_up_u64(raw_bytes, alignment);
        let chosen = if enable_reuse {
            slots
                .iter()
                .enumerate()
                .find(|(_, (_, ranges, _))| {
                    ranges.iter().all(|&(rs, re)| !interferes(start, end, rs, re))
                })
                .map(|(i, _)| i)
        } else {
            None
        };
        match chosen {
            Some(idx) => {
                let slot = &mut slots[idx];
                slot.0 = slot.0.max(size);
                slot.1.push((start, end));
                slot.2.push(handle);
            }
            None => {
                slots.push((size, vec![(start, end)], vec![handle]));
            }
        }
    }

    let mut offset = 0u64;
    let mut out = Vec::with_capacity(slots.len());
    for (idx, (byte_size, _, assigned_buffers)) in slots.into_iter().enumerate() {
        out.push(ScratchSlot {
            id: ScratchSlotId(idx as u32),
            byte_size,
            byte_offset: offset,
            assigned_buffers,
        });
        offset = offset.saturating_add(byte_size);
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn allocate_scratch(
    graph: &ComputeGraph,
    stages: &[PlannedStage],
    stage_adj: &[BTreeSet<usize>],
    eliminated_all: &[BufferHandle],
    sb_sources: &BTreeSet<BufferHandle>,
    sb_dsts: &BTreeSet<BufferHandle>,
    buffer_bytes: &BTreeMap<BufferHandle, u64>,
    options: &PlanOptions,
    unfused_transient_bytes: u64,
    reused_only_peak_bytes: u64,
    direct_render_bindings: Vec<DirectRenderBinding>,
) -> ScratchPlan {
    let direct_render_bufs: BTreeSet<BufferHandle> =
        direct_render_bindings.iter().map(|b| b.buffer).collect();
    let eliminated_set: BTreeSet<BufferHandle> = eliminated_all.iter().copied().collect();

    // Classify resident buffers (kept live across frames without reallocation).
    let mut resident_buffers = BTreeMap::new();
    for &h in buffer_bytes.keys() {
        if eliminated_set.contains(&h) {
            continue;
        }
        let Some(decl) = graph.buffer(h.id) else {
            continue;
        };
        let role = if matches!(decl.shape, BufferShape::RenderTarget { .. }) {
            Some(ResidentBufferRole::RenderTarget)
        } else if direct_render_bufs.contains(&h) {
            Some(ResidentBufferRole::DirectRenderVertex)
        } else if graph.external_inputs.contains(&h) {
            Some(ResidentBufferRole::Input)
        } else if graph.final_outputs.contains(&h) {
            Some(ResidentBufferRole::Output)
        } else if sb_sources.contains(&h)
            || sb_dsts.contains(&h)
            || matches!(
                decl.lifetime,
                BufferLifetime::StepState | BufferLifetime::Persistent
            )
        {
            Some(ResidentBufferRole::PersistentStepState)
        } else {
            None
        };
        if let Some(r) = role {
            resident_buffers.insert(h, r);
        }
    }

    // Build exact stage-index liveness intervals for live transient buffers.
    let mut intervals: BTreeMap<BufferHandle, (usize, usize)> = BTreeMap::new();
    for (si, st) in stages.iter().enumerate() {
        for &h in &st.outputs {
            if !eliminated_set.contains(&h)
                && is_scratch_candidate(graph, h, sb_sources, sb_dsts, &direct_render_bufs)
            {
                intervals
                    .entry(h)
                    .and_modify(|iv| iv.0 = iv.0.min(si))
                    .or_insert((si, si));
            }
        }
        for &h in &st.external_inputs {
            if !eliminated_set.contains(&h)
                && is_scratch_candidate(graph, h, sb_sources, sb_dsts, &direct_render_bufs)
            {
                intervals
                    .entry(h)
                    .and_modify(|iv| iv.1 = iv.1.max(si))
                    .or_insert((si, si));
            }
        }
    }

    // Compute same-step reachability for concurrency interference across parallel queues.
    let mut same_step_reach = vec![HashSet::new(); stages.len()];
    if options.enable_overlap {
        let base_reach = compute_stage_reach(stage_adj);
        for (i, si) in stages.iter().enumerate() {
            for (j, sj) in stages.iter().enumerate() {
                if i == j || si.step != sj.step || base_reach[i].contains(&j) {
                    same_step_reach[i].insert(j);
                }
            }
        }
    } else {
        for reach in &mut same_step_reach {
            reach.extend(0..stages.len());
        }
    }

    let alignment = options.buffer_alignment.max(1);
    let slots = color_intervals(
        &intervals,
        &same_step_reach,
        buffer_bytes,
        alignment,
        options.enable_scratch_reuse,
    );
    let mut assignments = BTreeMap::new();
    for slot in &slots {
        for &h in &slot.assigned_buffers {
            let (first_def_stage, last_use_stage) = intervals[&h];
            assignments.insert(
                h,
                ScratchAssignment {
                    slot: slot.id,
                    byte_offset: slot.byte_offset,
                    byte_size: buffer_bytes.get(&h).copied().unwrap_or(0),
                    first_def_stage,
                    last_use_stage,
                },
            );
        }
    }
    let fused_peak_bytes = slots
        .iter()
        .map(|s| s.byte_size)
        .fold(0u64, u64::saturating_add);
    let arena_bytes = slots
        .last()
        .map_or(0, |s| s.byte_offset.saturating_add(s.byte_size));

    ScratchPlan {
        slots,
        assignments,
        unfused_transient_bytes,
        reused_only_peak_bytes,
        fused_peak_bytes,
        arena_bytes,
        eliminated_buffers: eliminated_all.to_vec(),
        resident_buffers,
        direct_render_bindings,
        steady_frame_growth_bytes: 0,
    }
}

pub(super) fn emit_stage_barriers(
    stages: &mut [PlannedStage],
    assignments: &BTreeMap<BufferHandle, ScratchAssignment>,
) {
    let mut last_writer_buf: BTreeMap<BufferHandle, StageId> = BTreeMap::new();
    let mut last_readers_buf: BTreeMap<BufferHandle, Vec<StageId>> = BTreeMap::new();
    let mut last_writer_slot: BTreeMap<ScratchSlotId, (StageId, BufferHandle)> = BTreeMap::new();
    let mut last_readers_slot: BTreeMap<ScratchSlotId, Vec<(StageId, BufferHandle)>> =
        BTreeMap::new();

    for st in stages.iter_mut() {
        let mut barriers = BTreeSet::new();
        for &inp in &st.external_inputs {
            if let Some(&ws) = last_writer_buf.get(&inp) {
                if ws != st.id {
                    barriers.insert(StageBarrier {
                        from_stage: ws,
                        kind: StageBarrierKind::ReadAfterWrite,
                        buffer: inp,
                        scratch_slot: assignments.get(&inp).map(|a| a.slot),
                    });
                }
            }
            if let Some(a) = assignments.get(&inp) {
                if let Some(&(ws, wbuf)) = last_writer_slot.get(&a.slot) {
                    if ws != st.id && wbuf != inp {
                        barriers.insert(StageBarrier {
                            from_stage: ws,
                            kind: StageBarrierKind::ReadAfterWrite,
                            buffer: inp,
                            scratch_slot: Some(a.slot),
                        });
                    }
                }
            }
        }
        for &out in &st.outputs {
            if let Some(&ws) = last_writer_buf.get(&out) {
                if ws != st.id {
                    barriers.insert(StageBarrier {
                        from_stage: ws,
                        kind: StageBarrierKind::WriteAfterWrite,
                        buffer: out,
                        scratch_slot: assignments.get(&out).map(|a| a.slot),
                    });
                }
            }
            if let Some(rs) = last_readers_buf.get(&out) {
                for &r in rs {
                    if r != st.id {
                        barriers.insert(StageBarrier {
                            from_stage: r,
                            kind: StageBarrierKind::WriteAfterRead,
                            buffer: out,
                            scratch_slot: assignments.get(&out).map(|a| a.slot),
                        });
                    }
                }
            }
            if let Some(a) = assignments.get(&out) {
                if let Some(&(ws, _)) = last_writer_slot.get(&a.slot) {
                    if ws != st.id {
                        barriers.insert(StageBarrier {
                            from_stage: ws,
                            kind: StageBarrierKind::WriteAfterWrite,
                            buffer: out,
                            scratch_slot: Some(a.slot),
                        });
                    }
                }
                if let Some(rs) = last_readers_slot.get(&a.slot) {
                    for &(r, _) in rs {
                        if r != st.id {
                            barriers.insert(StageBarrier {
                                from_stage: r,
                                kind: StageBarrierKind::WriteAfterRead,
                                buffer: out,
                                scratch_slot: Some(a.slot),
                            });
                        }
                    }
                }
            }
        }
        st.barriers = barriers.into_iter().collect();

        for &inp in &st.external_inputs {
            last_readers_buf.entry(inp).or_default().push(st.id);
            if let Some(a) = assignments.get(&inp) {
                last_readers_slot.entry(a.slot).or_default().push((st.id, inp));
            }
        }
        for &out in &st.outputs {
            last_writer_buf.insert(out, st.id);
            last_readers_buf.remove(&out);
            if let Some(a) = assignments.get(&out) {
                last_writer_slot.insert(a.slot, (st.id, out));
                last_readers_slot.remove(&a.slot);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::build_shards;

    #[test]
    fn build_shards_saturates_near_u64_max() {
        let total = u64::MAX - 5;
        let tile = 1024u64;
        let tc = total.div_ceil(tile);
        let shards = build_shards(total, tc, tile, 2);
        assert_eq!(shards.len(), 2);
        assert_eq!(shards[0].elem_start, 0);
        assert_eq!(shards[1].elem_start, shards[0].elem_end);
        assert_eq!(shards[1].elem_end, total);
    }
}
