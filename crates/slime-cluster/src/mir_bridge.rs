//! Bridge placing a typed `slime_mir::graph::ComputeGraph` onto heterogeneous
//! multi-node, multi-device cluster topologies with explicit link-byte accounting
//! and replay-safe side-effect boundary tagging.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use slime_mir::graph::{
    BufferHandle, BufferId, BufferShape, ComputeGraph, GraphOp, NodeId as MirNodeId,
    PurityContract,
};
use slime_mir::Type;

use crate::graph::{
    ClusterGraph, ClusterNode, DeviceKind, DevicePlacement, LinkBytes, StageId, StageOp, StageSpec,
    TensorEdge,
};

/// Heterogeneous cluster topology supplied to [`place_mir_compute_graph`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClusterTopology {
    /// Available machines and their CPU/GPU devices, memory capacities, and link bandwidths.
    pub nodes: Vec<ClusterNode>,
}

/// Errors returned when a MIR [`ComputeGraph`] cannot be placed cleanly across a cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterError {
    /// Cluster topology contains no machines.
    EmptyCluster,
    /// Compute graph contains no nodes.
    EmptyGraph,
    /// Referenced logical buffer ID is absent from `graph.buffers`.
    MissingBuffer(BufferId),
    /// Node references an unknown predecessor in `after`.
    MissingNode(MirNodeId),
    /// Multiple nodes share the same MIR [`MirNodeId`].
    DuplicateNode(MirNodeId),
    /// Multiple outputs claim the same logical [`BufferHandle`].
    DuplicateProducer(BufferHandle),
    /// Buffer shape lacks a static byte bound required for deterministic placement.
    UnsupportedShape {
        /// Name of the buffer whose shape cannot be statically sized.
        buffer: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Element type cannot be mapped to a fixed packed wire size.
    UnsupportedElementType {
        /// Name of the buffer carrying the unsupported element type.
        buffer: String,
        /// Debug description of the MIR type.
        ty: String,
    },
    /// Byte calculation overflowed `u64`.
    Overflow(String),
    /// No machine/device in the topology can legally run the node.
    NoCompatibleDevice {
        /// Node name that failed placement.
        node: String,
        /// Required capability or device reason.
        reason: String,
    },
    /// Underlying [`ClusterGraph`] validation or capacity placement failed.
    PlacementFailed(String),
}

impl fmt::Display for ClusterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCluster => write!(f, "E_CLUSTER_EMPTY: cluster topology has no nodes"),
            Self::EmptyGraph => write!(f, "E_GRAPH_EMPTY: MIR compute graph has no nodes"),
            Self::MissingBuffer(id) => write!(f, "E_MISSING_BUFFER: buffer {} not declared", id.0),
            Self::MissingNode(id) => write!(f, "E_MISSING_NODE: node {} not declared", id.0),
            Self::DuplicateNode(id) => {
                write!(f, "E_DUPLICATE_NODE: node {} declared more than once", id.0)
            }
            Self::DuplicateProducer(buf) => write!(
                f,
                "E_DUPLICATE_PRODUCER: buffer {}@{} has more than one producer",
                buf.id.0, buf.version.0
            ),
            Self::UnsupportedShape { buffer, reason } => {
                write!(f, "E_UNSUPPORTED_SHAPE: buffer `{buffer}`: {reason}")
            }
            Self::UnsupportedElementType { buffer, ty } => {
                write!(f, "E_UNSUPPORTED_TYPE: buffer `{buffer}` has unsupported element type {ty}")
            }
            Self::Overflow(msg) => write!(f, "E_GRAPH_OVERFLOW: {msg}"),
            Self::NoCompatibleDevice { node, reason } => {
                write!(f, "E_NO_DEVICE: node `{node}`: {reason}")
            }
            Self::PlacementFailed(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ClusterError {}

/// Purity and recovery classification propagated from MIR into cluster execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirPurityTag {
    /// Side-effect-free kernel safe to replay deterministically after worker loss.
    Pure,
    /// GPU render consumer tied to a GPU device.
    GpuDraw,
    /// Host capability boundary that must stay pinned to CPU and guarded by idempotency ledger.
    ImpureEffect {
        /// Capability name required by the node.
        capability: String,
    },
}

/// Per-stage metadata linking a cluster [`StageId`] back to its MIR [`MirNodeId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirStageAnnotation {
    /// Source MIR graph node identifier.
    pub mir_node: MirNodeId,
    /// Assigned cluster stage identifier.
    pub stage: StageId,
    /// Human-readable MIR node name.
    pub name: String,
    /// Static operator label (`map`, `zip`, `filter`, `prefix_scan`, `reduce`, `scatter`, `render`).
    pub op_kind: &'static str,
    /// Purity classification derived from [`PurityContract`].
    pub purity: MirPurityTag,
    /// Whether executing the stage twice produces identical observable state.
    pub idempotent: bool,
    /// Whether the stage may be safely replayed after a mid-step worker failure.
    pub replay_safe: bool,
    /// Estimated memory footprint in bytes (inputs + outputs).
    pub mem_bytes: u64,
}

/// Explicit per-edge byte transfer produced when a producer and consumer reside on different devices/nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirLinkTransfer {
    /// Producer cluster stage.
    pub from_stage: StageId,
    /// Consumer cluster stage.
    pub to_stage: StageId,
    /// Transferred logical buffer identifier.
    pub buffer_id: BufferId,
    /// Transferred logical buffer version.
    pub buffer_version: u32,
    /// Transferred logical buffer name.
    pub buffer_name: String,
    /// Exact payload size in bytes.
    pub bytes: u64,
    /// True when producer and consumer reside on different machines.
    pub inter_machine: bool,
    /// True when producer and consumer reside on different devices on the same machine.
    pub cross_device: bool,
}

/// Result of placing a MIR [`ComputeGraph`] across a [`ClusterTopology`].
#[derive(Debug, Clone)]
pub struct MirClusterPlacement {
    /// Validated cluster DAG constructed from the MIR compute graph.
    pub cluster_graph: ClusterGraph,
    /// Assigned `(node, device)` placement for each stage in graph order.
    pub placements: Vec<DevicePlacement>,
    /// Aggregated per-link byte totals across distinct `(node, device)` pairs.
    pub links: Vec<LinkBytes>,
    /// Individual cross-device and inter-machine buffer transfers.
    pub transfers: Vec<MirLinkTransfer>,
    /// Purity, idempotency, and replay-safety tags for every placed stage.
    pub annotations: Vec<MirStageAnnotation>,
}

impl MirClusterPlacement {
    /// Total bytes crossing machine boundaries.
    pub fn inter_machine_bytes(&self) -> u64 {
        self.links
            .iter()
            .filter(|l| l.inter_machine)
            .map(|l| l.bytes)
            .fold(0u64, u64::saturating_add)
    }

    /// True when any stage introduces a non-idempotent side-effect boundary.
    pub fn has_side_effect_boundaries(&self) -> bool {
        self.annotations.iter().any(|a| !a.replay_safe)
    }
}

fn elem_byte_size(ty: &Type, buffer_name: &str) -> Result<u64, ClusterError> {
    match ty {
        Type::Bool | Type::I32 | Type::U32 | Type::F32 => Ok(4),
        Type::I64 | Type::U64 | Type::F64 => Ok(8),
        Type::Vec2 => Ok(8),
        Type::Vec3 => Ok(12),
        Type::Vec4 => Ok(16),
        Type::Mat4 => Ok(64),
        other => Err(ClusterError::UnsupportedElementType {
            buffer: buffer_name.to_owned(),
            ty: format!("{other:?}"),
        }),
    }
}

fn shape_element_count(shape: &BufferShape, buffer_name: &str) -> Result<u64, ClusterError> {
    match shape {
        BufferShape::Dynamic1D { max_len: Some(n) } => Ok(*n),
        BufferShape::Dynamic1D { max_len: None } => Err(ClusterError::UnsupportedShape {
            buffer: buffer_name.to_owned(),
            reason: "unbounded Dynamic1D buffer has no static byte size".to_owned(),
        }),
        other => other.element_count().ok_or_else(|| ClusterError::UnsupportedShape {
            buffer: buffer_name.to_owned(),
            reason: "shape element count overflowed u64".to_owned(),
        }),
    }
}

fn buffer_byte_len(graph: &ComputeGraph, id: BufferId) -> Result<u64, ClusterError> {
    let decl = graph.buffer(id).ok_or(ClusterError::MissingBuffer(id))?;
    if let Some(cap) = decl.byte_capacity {
        if cap == 0 {
            return Err(ClusterError::UnsupportedShape {
                buffer: decl.name.clone(),
                reason: "zero-byte buffer capacity".to_owned(),
            });
        }
        if cap % 4 != 0 {
            return Err(ClusterError::UnsupportedShape {
                buffer: decl.name.clone(),
                reason: format!("buffer byte capacity {cap} is not 4-byte aligned"),
            });
        }
        return Ok(cap);
    }
    let elem = elem_byte_size(&decl.elem_ty, &decl.name)?;
    let count = shape_element_count(&decl.shape, &decl.name)?;
    if count == 0 {
        return Err(ClusterError::UnsupportedShape {
            buffer: decl.name.clone(),
            reason: "zero-element buffer".to_owned(),
        });
    }
    count
        .checked_mul(elem)
        .ok_or_else(|| ClusterError::Overflow(format!("buffer `{}` byte length overflow", decl.name)))
}

fn op_kind_and_stage(op: &GraphOp) -> (&'static str, StageOp, bool) {
    match op {
        GraphOp::Map { .. } => ("map", StageOp::MatMul, true),
        GraphOp::Zip { .. } => ("zip", StageOp::MatMul, true),
        GraphOp::Filter { .. } => ("filter", StageOp::AttentionStep, true),
        GraphOp::PrefixScan { .. } => ("prefix_scan", StageOp::AttentionStep, true),
        GraphOp::Reduce { .. } => ("reduce", StageOp::GradAllReduce, true),
        GraphOp::Scatter { .. } => ("scatter", StageOp::AttentionStep, true),
        GraphOp::RenderConsumer { .. } => ("render", StageOp::AttentionStep, true),
    }
}

/// Validates and places a typed MIR [`ComputeGraph`] onto a heterogeneous [`ClusterTopology`].
///
/// Pure kernels prefer GPU devices and are tagged `replay_safe = true`.
/// `PurityContract::ImpureEffect` nodes are pinned strictly to CPU devices and tagged
/// `idempotent = false, replay_safe = false` so recovery guards them via `EffectLedger`.
/// `GraphOp::RenderConsumer` and `PurityContract::GpuDraw` fail closed when no GPU exists.
pub fn place_mir_compute_graph(
    graph: &ComputeGraph,
    cluster: &ClusterTopology,
) -> Result<MirClusterPlacement, ClusterError> {
    if cluster.nodes.is_empty() {
        return Err(ClusterError::EmptyCluster);
    }
    if graph.nodes.is_empty() {
        return Err(ClusterError::EmptyGraph);
    }

    let has_cpu = cluster
        .nodes
        .iter()
        .any(|n| n.devices.iter().any(|d| matches!(d, DeviceKind::Cpu)));
    let gpu_slots: Vec<(crate::graph::NodeId, DeviceKind)> = cluster
        .nodes
        .iter()
        .flat_map(|n| {
            n.devices
                .iter()
                .copied()
                .filter(|d| matches!(d, DeviceKind::Gpu(_)))
                .map(move |d| (n.id, d))
        })
        .collect();
    let mut gpu_rr = 0usize;

    let mut mir_to_stage: BTreeMap<MirNodeId, StageId> = BTreeMap::new();
    let mut stages = Vec::with_capacity(graph.nodes.len());
    let mut annotations = Vec::with_capacity(graph.nodes.len());
    let mut producers: BTreeMap<BufferHandle, MirNodeId> = BTreeMap::new();

    for (idx, node) in graph.nodes.iter().enumerate() {
        let sid = StageId(idx as u32);
        if mir_to_stage.insert(node.id, sid).is_some() {
            return Err(ClusterError::DuplicateNode(node.id));
        }
        for out in &node.outputs {
            let _ = buffer_byte_len(graph, out.buffer.id)?;
            if producers.insert(out.buffer, node.id).is_some() {
                return Err(ClusterError::DuplicateProducer(out.buffer));
            }
        }
        let mut mem_bytes = 0u64;
        for edge in node.inputs.iter().chain(node.outputs.iter()) {
            let bytes = buffer_byte_len(graph, edge.buffer.id)?;
            mem_bytes = mem_bytes
                .checked_add(bytes)
                .ok_or_else(|| ClusterError::Overflow(format!("stage `{}` memory overflow", node.name)))?;
        }
        let (op_kind, base_op, prefers_gpu_op) = op_kind_and_stage(&node.op);
        let needs_gpu = matches!(node.op, GraphOp::RenderConsumer { .. })
            || matches!(node.purity, PurityContract::GpuDraw);
        let (op, prefers_gpu, pinned_node, pinned_device, purity, idempotent, replay_safe) = match &node.purity {
            PurityContract::Pure => {
                let (pin_n, pin_d) = if needs_gpu {
                    if gpu_slots.is_empty() {
                        return Err(ClusterError::NoCompatibleDevice {
                            node: node.name.clone(),
                            reason: "render node requires a GPU device".to_owned(),
                        });
                    }
                    let (nid, gdev) = gpu_slots[gpu_rr % gpu_slots.len()];
                    gpu_rr += 1;
                    (Some(nid), Some(gdev))
                } else {
                    (None, None)
                };
                (base_op, prefers_gpu_op, pin_n, pin_d, MirPurityTag::Pure, true, true)
            }
            PurityContract::GpuDraw => {
                if gpu_slots.is_empty() {
                    return Err(ClusterError::NoCompatibleDevice {
                        node: node.name.clone(),
                        reason: "GpuDraw node requires a GPU device".to_owned(),
                    });
                }
                let (nid, gdev) = gpu_slots[gpu_rr % gpu_slots.len()];
                gpu_rr += 1;
                (base_op, true, Some(nid), Some(gdev), MirPurityTag::GpuDraw, false, false)
            }
            PurityContract::ImpureEffect { capability, .. } => {
                if needs_gpu {
                    return Err(ClusterError::NoCompatibleDevice {
                        node: node.name.clone(),
                        reason: format!(
                            "GPU render node cannot carry impure capability `{capability}`"
                        ),
                    });
                }
                if !has_cpu {
                    return Err(ClusterError::NoCompatibleDevice {
                        node: node.name.clone(),
                        reason: format!(
                            "impure capability `{capability}` requires a CPU host device"
                        ),
                    });
                }
                (
                    StageOp::EffectCommit,
                    false,
                    None,
                    Some(DeviceKind::Cpu),
                    MirPurityTag::ImpureEffect {
                        capability: capability.clone(),
                    },
                    false,
                    false,
                )
            }
        };

        stages.push(StageSpec {
            id: sid,
            name: node.name.clone(),
            op,
            mem_required_bytes: mem_bytes,
            prefers_gpu,
            pinned_node,
            pinned_device,
        });
        annotations.push(MirStageAnnotation {
            mir_node: node.id,
            stage: sid,
            name: node.name.clone(),
            op_kind,
            purity,
            idempotent,
            replay_safe,
            mem_bytes,
        });
    }

    let mut edges = Vec::new();
    let mut edge_meta: Vec<(StageId, StageId, BufferHandle, String, u64)> = Vec::new();
    let mut push_edge = |src_mir: MirNodeId, dst_mir: MirNodeId, buf: BufferHandle| -> Result<(), ClusterError> {
        let src = mir_to_stage[&src_mir];
        let dst = mir_to_stage[&dst_mir];
        let decl = graph.buffer(buf.id).ok_or(ClusterError::MissingBuffer(buf.id))?;
        let bytes = buffer_byte_len(graph, buf.id)?;
        let (numel, elem_bytes) = if bytes % 8 == 0 {
            (bytes / 8, 8)
        } else if bytes % 4 == 0 {
            (bytes / 4, 4)
        } else {
            return Err(ClusterError::UnsupportedShape {
                buffer: decl.name.clone(),
                reason: format!("buffer byte size {bytes} is not 4-byte aligned"),
            });
        };
        edges.push(TensorEdge {
            src,
            dst,
            tensor_name: decl.name.clone(),
            numel,
            elem_bytes,
        });
        edge_meta.push((src, dst, buf, decl.name.clone(), bytes));
        Ok(())
    };

    let mut carried_from: BTreeMap<BufferHandle, BufferHandle> = BTreeMap::new();
    for sb in &graph.step_boundaries {
        for &(src_h, dst_h) in &sb.carried {
            carried_from.insert(dst_h, src_h);
        }
    }

    let mut after_edges: Vec<(usize, usize)> = Vec::new();
    for node in &graph.nodes {
        let dst_idx = mir_to_stage[&node.id].0 as usize;
        for &dep in &node.after {
            let Some(&dep_stage) = mir_to_stage.get(&dep) else {
                return Err(ClusterError::MissingNode(dep));
            };
            after_edges.push((dep_stage.0 as usize, dst_idx));
        }
        for input in &node.inputs {
            if let Some(&src_mir) = producers.get(&input.buffer) {
                push_edge(src_mir, node.id, input.buffer)?;
            } else if let Some(&prev_buf) = carried_from.get(&input.buffer) {
                if let Some(&src_mir) = producers.get(&prev_buf) {
                    push_edge(src_mir, node.id, prev_buf)?;
                }
            } else if !graph.external_inputs.contains(&input.buffer) {
                return Err(ClusterError::MissingBuffer(input.buffer.id));
            }
        }
    }

    // Validate acyclicity across buffer edges and `after`-ordering edges together
    // without adding synthetic zero-payload edges that would skew link-byte totals.
    let mut indeg = vec![0usize; stages.len()];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); stages.len()];
    for e in &edges {
        adj[e.src.0 as usize].push(e.dst.0 as usize);
        indeg[e.dst.0 as usize] += 1;
    }
    for (u, v) in after_edges {
        adj[u].push(v);
        indeg[v] += 1;
    }
    let mut queue: VecDeque<usize> = indeg
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| (d == 0).then_some(i))
        .collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for &v in &adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if visited != stages.len() {
        return Err(ClusterError::PlacementFailed(
            "E_GRAPH_CYCLE: cycle detected in compute graph".to_owned(),
        ));
    }

    let cluster_graph = ClusterGraph {
        nodes: cluster.nodes.clone(),
        stages,
        edges,
    };
    let (placements, links) = cluster_graph
        .place_stages()
        .map_err(ClusterError::PlacementFailed)?;

    let place_by_stage: BTreeMap<StageId, &DevicePlacement> =
        placements.iter().map(|p| (p.stage, p)).collect();
    let mut transfers = Vec::new();
    for (src, dst, buf, name, bytes) in edge_meta {
        let psrc = place_by_stage[&src];
        let pdst = place_by_stage[&dst];
        if psrc.node != pdst.node || psrc.device != pdst.device {
            transfers.push(MirLinkTransfer {
                from_stage: src,
                to_stage: dst,
                buffer_id: buf.id,
                buffer_version: buf.version.0,
                buffer_name: name,
                bytes,
                inter_machine: psrc.node != pdst.node,
                cross_device: psrc.node == pdst.node && psrc.device != pdst.device,
            });
        }
    }

    Ok(MirClusterPlacement {
        cluster_graph,
        placements,
        links,
        transfers,
        annotations,
    })
}

/// Data-parallel multi-GPU / multi-node sharding over a validated MIR [`ComputeGraph`].
///
/// Validates `graph` with [`place_mir_compute_graph`], then partitions splittable pure
/// `Map`/`Zip` stages across all available GPU devices (or CPU devices if the topology
/// has no GPUs), inserting explicit shard-to-gather `GradAllReduce` edges with exact
/// per-link byte accounting across machines and devices.
pub fn shard_mir_compute_graph(
    graph: &ComputeGraph,
    cluster: &ClusterTopology,
) -> Result<MirClusterPlacement, ClusterError> {
    let base = place_mir_compute_graph(graph, cluster)?;
    let gpu_slots: Vec<(crate::graph::NodeId, DeviceKind)> = cluster
        .nodes
        .iter()
        .flat_map(|n| {
            n.devices
                .iter()
                .copied()
                .filter(|d| matches!(d, DeviceKind::Gpu(_)))
                .map(move |d| (n.id, d))
        })
        .collect();
    let slots = if !gpu_slots.is_empty() {
        gpu_slots
    } else {
        cluster
            .nodes
            .iter()
            .flat_map(|n| n.devices.iter().copied().map(move |d| (n.id, d)))
            .collect()
    };
    if slots.len() <= 1 {
        return Ok(base);
    }
    let shard_count = slots.len();
    let mut stages = Vec::new();
    let mut edges = Vec::new();
    let mut annotations = Vec::new();
    let mut edge_meta: Vec<(StageId, StageId, BufferHandle, String, u64)> = Vec::new();
    let mut node_out_stage: BTreeMap<MirNodeId, StageId> = BTreeMap::new();
    let mut producers: BTreeMap<BufferHandle, MirNodeId> = BTreeMap::new();
    for node in &graph.nodes {
        for out in &node.outputs {
            producers.insert(out.buffer, node.id);
        }
    }
    let mut base_ann_by_node: BTreeMap<MirNodeId, &MirStageAnnotation> = BTreeMap::new();
    for ann in &base.annotations {
        base_ann_by_node.insert(ann.mir_node, ann);
    }
    let mut next_stage_id = 0u32;
    let mut node_first_stages: BTreeMap<MirNodeId, Vec<StageId>> = BTreeMap::new();

    for node in &graph.nodes {
        let base_ann = base_ann_by_node[&node.id];
        let splittable_buf = if matches!(node.purity, PurityContract::Pure)
            && matches!(node.op, GraphOp::Map { .. } | GraphOp::Zip { .. })
            && node.outputs.len() == 1
        {
            let h = node.outputs[0].buffer;
            let decl = graph.buffer(h.id).ok_or(ClusterError::MissingBuffer(h.id))?;
            let count = shape_element_count(&decl.shape, &decl.name)?;
            let elem = elem_byte_size(&decl.elem_ty, &decl.name)?;
            (count >= shard_count as u64 && (elem == 4 || elem == 8))
                .then_some((h, decl.name.clone(), count, elem))
        } else {
            None
        };

        if let Some((out_h, out_name, total_count, elem_bytes)) = splittable_buf {
            let base_elems = total_count / shard_count as u64;
            let rem = total_count % shard_count as u64;
            let mut shard_ids = Vec::with_capacity(shard_count);
            for (sidx, &(nid, dev)) in slots.iter().enumerate() {
                let s_elems = base_elems + u64::from((sidx as u64) < rem);
                let s_bytes = s_elems
                    .checked_mul(elem_bytes)
                    .ok_or_else(|| ClusterError::Overflow("shard bytes overflow".to_owned()))?;
                let sid = StageId(next_stage_id);
                next_stage_id += 1;
                stages.push(StageSpec {
                    id: sid,
                    name: format!("{}_shard_{sidx}", node.name),
                    op: StageOp::MatMul,
                    mem_required_bytes: s_bytes.max(base_ann.mem_bytes / shard_count as u64),
                    prefers_gpu: matches!(dev, DeviceKind::Gpu(_)),
                    pinned_node: Some(nid),
                    pinned_device: Some(dev),
                });
                annotations.push(MirStageAnnotation {
                    mir_node: node.id,
                    stage: sid,
                    name: format!("{}_shard_{sidx}", node.name),
                    op_kind: base_ann.op_kind,
                    purity: base_ann.purity.clone(),
                    idempotent: base_ann.idempotent,
                    replay_safe: base_ann.replay_safe,
                    mem_bytes: s_bytes,
                });
                shard_ids.push((sid, s_elems, s_bytes));
            }
            let gather_id = StageId(next_stage_id);
            next_stage_id += 1;
            let (gnid, gdev) = slots
                .iter()
                .enumerate()
                .max_by_key(|(idx, (nid, _))| {
                    let mem = cluster
                        .nodes
                        .iter()
                        .find(|n| n.id == *nid)
                        .map_or(0, |n| n.mem_bytes);
                    // Prefer the largest-capacity node; break ties in favor of the earliest slot.
                    (mem, usize::MAX - *idx)
                })
                .map_or(slots[0], |(_, &slot)| slot);
            let total_bytes = total_count
                .checked_mul(elem_bytes)
                .ok_or_else(|| ClusterError::Overflow("gather bytes overflow".to_owned()))?;
            stages.push(StageSpec {
                id: gather_id,
                name: format!("{}_gather", node.name),
                op: StageOp::GradAllReduce,
                mem_required_bytes: total_bytes,
                prefers_gpu: matches!(gdev, DeviceKind::Gpu(_)),
                pinned_node: Some(gnid),
                pinned_device: Some(gdev),
            });
            annotations.push(MirStageAnnotation {
                mir_node: node.id,
                stage: gather_id,
                name: format!("{}_gather", node.name),
                op_kind: "reduce",
                purity: MirPurityTag::Pure,
                idempotent: true,
                replay_safe: true,
                mem_bytes: total_bytes,
            });
            for (sid, s_elems, s_bytes) in &shard_ids {
                let (numel, eb) = if s_bytes % 8 == 0 {
                    (s_bytes / 8, 8)
                } else {
                    (*s_elems, elem_bytes)
                };
                edges.push(TensorEdge {
                    src: *sid,
                    dst: gather_id,
                    tensor_name: format!("{out_name}_shard"),
                    numel,
                    elem_bytes: eb,
                });
                edge_meta.push((*sid, gather_id, out_h, out_name.clone(), *s_bytes));
            }
            node_first_stages.insert(node.id, shard_ids.into_iter().map(|(s, _, _)| s).collect());
            node_out_stage.insert(node.id, gather_id);
        } else {
            let sid = StageId(next_stage_id);
            next_stage_id += 1;
            let orig_spec = &base.cluster_graph.stages[base_ann.stage.0 as usize];
            stages.push(StageSpec {
                id: sid,
                ..orig_spec.clone()
            });
            annotations.push(MirStageAnnotation {
                stage: sid,
                ..base_ann.clone()
            });
            node_first_stages.insert(node.id, vec![sid]);
            node_out_stage.insert(node.id, sid);
        }
    }

    for node in &graph.nodes {
        let dsts = &node_first_stages[&node.id];
        for input in &node.inputs {
            let Some(&src_mir) = producers.get(&input.buffer) else {
                continue;
            };
            let src_stage = node_out_stage[&src_mir];
            let decl = graph.buffer(input.buffer.id).ok_or(ClusterError::MissingBuffer(input.buffer.id))?;
            let bytes = buffer_byte_len(graph, input.buffer.id)?;
            let per_dst = dsts.len() as u64;
            for (idx, &dst_stage) in dsts.iter().enumerate() {
                let part = bytes / per_dst + u64::from((idx as u64) < (bytes % per_dst));
                let part_aligned = if part == 0 {
                    4
                } else if !part.is_multiple_of(4) {
                    part + (4 - part % 4)
                } else {
                    part
                };
                let (numel, eb) = if part_aligned % 8 == 0 {
                    (part_aligned / 8, 8)
                } else {
                    (part_aligned / 4, 4)
                };
                edges.push(TensorEdge {
                    src: src_stage,
                    dst: dst_stage,
                    tensor_name: decl.name.clone(),
                    numel,
                    elem_bytes: eb,
                });
                edge_meta.push((src_stage, dst_stage, input.buffer, decl.name.clone(), part_aligned));
            }
        }
    }

    let cluster_graph = ClusterGraph {
        nodes: cluster.nodes.clone(),
        stages,
        edges,
    };
    let (placements, links) = cluster_graph
        .place_stages()
        .map_err(ClusterError::PlacementFailed)?;
    let place_by_stage: BTreeMap<StageId, &DevicePlacement> =
        placements.iter().map(|p| (p.stage, p)).collect();
    let mut transfers = Vec::new();
    for (src, dst, buf, name, bytes) in edge_meta {
        let psrc = place_by_stage[&src];
        let pdst = place_by_stage[&dst];
        if psrc.node != pdst.node || psrc.device != pdst.device {
            transfers.push(MirLinkTransfer {
                from_stage: src,
                to_stage: dst,
                buffer_id: buf.id,
                buffer_version: buf.version.0,
                buffer_name: name,
                bytes,
                inter_machine: psrc.node != pdst.node,
                cross_device: psrc.node == pdst.node && psrc.device != pdst.device,
            });
        }
    }
    Ok(MirClusterPlacement {
        cluster_graph,
        placements,
        links,
        transfers,
        annotations,
    })
}
