//! Typed compute graph spanning CPU, multiple GPUs, and separate machines,
//! with automatic cost-aware placement and exact per-link byte accounting.

use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StageId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceKind {
    Cpu,
    Gpu(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterNode {
    pub id: NodeId,
    pub host: String,
    pub devices: Vec<DeviceKind>,
    pub mem_bytes: u64,
    pub link_bw_bps: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageOp {
    MatMul,
    AttentionStep,
    GradAllReduce,
    Checkpoint,
    EffectCommit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSpec {
    pub id: StageId,
    pub name: String,
    pub op: StageOp,
    pub mem_required_bytes: u64,
    pub prefers_gpu: bool,
    pub pinned_node: Option<NodeId>,
    pub pinned_device: Option<DeviceKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorEdge {
    pub src: StageId,
    pub dst: StageId,
    pub tensor_name: String,
    pub numel: u64,
    pub elem_bytes: u64,
}

impl TensorEdge {
    pub fn byte_len(&self) -> Result<u64, String> {
        self.numel
            .checked_mul(self.elem_bytes)
            .ok_or_else(|| "E_GRAPH_OVERFLOW: edge byte size overflow".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePlacement {
    pub stage: StageId,
    pub node: NodeId,
    pub device: DeviceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkBytes {
    pub from_node: NodeId,
    pub from_device: DeviceKind,
    pub to_node: NodeId,
    pub to_device: DeviceKind,
    pub inter_machine: bool,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ClusterGraph {
    pub nodes: Vec<ClusterNode>,
    pub stages: Vec<StageSpec>,
    pub edges: Vec<TensorEdge>,
}

impl ClusterGraph {
    pub fn validate(&self) -> Result<Vec<StageId>, String> {
        if self.nodes.is_empty() {
            return Err("E_CLUSTER_EMPTY: no cluster nodes".to_string());
        }
        let mut node_map = BTreeMap::new();
        for n in &self.nodes {
            if n.devices.is_empty() {
                return Err(format!("E_NODE_NO_DEVICE: node {}", n.id.0));
            }
            if node_map.insert(n.id, n).is_some() {
                return Err(format!("E_DUPLICATE_NODE: node {}", n.id.0));
            }
        }
        let mut stage_map = BTreeMap::new();
        let mut indeg = BTreeMap::new();
        let mut adj: BTreeMap<StageId, Vec<StageId>> = BTreeMap::new();
        for s in &self.stages {
            if let Some(pin) = s.pinned_node {
                if !node_map.contains_key(&pin) {
                    return Err(format!("E_MISSING_NODE: stage {} pins node {}", s.id.0, pin.0));
                }
            }
            if stage_map.insert(s.id, s).is_some() {
                return Err(format!("E_DUPLICATE_STAGE: stage {}", s.id.0));
            }
            indeg.insert(s.id, 0usize);
            adj.entry(s.id).or_default();
        }
        for e in &self.edges {
            if !stage_map.contains_key(&e.src) || !stage_map.contains_key(&e.dst) {
                return Err(format!(
                    "E_MISSING_STAGE: edge {} -> {}",
                    e.src.0, e.dst.0
                ));
            }
            if e.numel == 0 || (e.elem_bytes != 4 && e.elem_bytes != 8) {
                return Err(format!("E_INVALID_EDGE: {}", e.tensor_name));
            }
            let _ = e.byte_len()?;
            adj.entry(e.src).or_default().push(e.dst);
            *indeg.entry(e.dst).or_insert(0) += 1;
        }
        // Kahn topological sort rejects cycles.
        let mut q: VecDeque<StageId> = indeg
            .iter()
            .filter_map(|(&id, &d)| if d == 0 { Some(id) } else { None })
            .collect();
        let mut order = Vec::with_capacity(self.stages.len());
        while let Some(u) = q.pop_front() {
            order.push(u);
            if let Some(vs) = adj.get(&u) {
                for &v in vs {
                    if let Some(d) = indeg.get_mut(&v) {
                        *d -= 1;
                        if *d == 0 {
                            q.push_back(v);
                        }
                    }
                }
            }
        }
        if order.len() != self.stages.len() {
            return Err("E_GRAPH_CYCLE: cycle detected in cluster DAG".to_string());
        }
        Ok(order)
    }

    /// Places every stage on a legal `(node, device)` respecting pins, memory capacity,
    /// GPU preference (keeping effects/checkpoints pinned to CPU when unspecified),
    /// locality for sole sequential consumers, and multi-GPU / multi-node load balancing
    /// for independent roots and parallel fanout branches.
    pub fn place_stages(&self) -> Result<(Vec<DevicePlacement>, Vec<LinkBytes>), String> {
        let topo = self.validate()?;
        let mut used_mem: BTreeMap<NodeId, u64> = BTreeMap::new();
        let mut dev_load: BTreeMap<(NodeId, DeviceKind), usize> = BTreeMap::new();
        let mut placed: BTreeMap<StageId, DevicePlacement> = BTreeMap::new();
        let mut pred_edges: BTreeMap<StageId, Vec<(StageId, u64)>> = BTreeMap::new();
        let mut consumer_count: BTreeMap<StageId, usize> = BTreeMap::new();
        for e in &self.edges {
            let bytes = e.byte_len()?;
            pred_edges.entry(e.dst).or_default().push((e.src, bytes));
            *consumer_count.entry(e.src).or_insert(0) += 1;
        }
        let mut children_on_dev: BTreeMap<(StageId, NodeId, DeviceKind), usize> = BTreeMap::new();

        let node_by_id: BTreeMap<NodeId, (usize, &ClusterNode)> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(idx, n)| (n.id, (idx, n)))
            .collect();
        let stage_by_id: BTreeMap<StageId, &StageSpec> =
            self.stages.iter().map(|s| (s.id, s)).collect();

        for sid in topo {
            let st = stage_by_id[&sid];
            let preds = pred_edges.get(&sid).map(Vec::as_slice).unwrap_or(&[]);
            let must_cpu = matches!(st.op, StageOp::Checkpoint | StageOp::EffectCommit);
            let is_root = preds.is_empty();
            let is_fanout_sibling = preds.iter().any(|(src, _)| {
                let p = &placed[src];
                consumer_count.get(src).copied().unwrap_or(0) > 1
                    && children_on_dev
                        .get(&(*src, p.node, p.device))
                        .copied()
                        .unwrap_or(0)
                        > 0
            });

            let candidates: Vec<(usize, &ClusterNode)> = match st.pinned_node {
                Some(nid) => vec![node_by_id[&nid]],
                None => self.nodes.iter().enumerate().collect(),
            };

            #[derive(PartialEq, Eq, PartialOrd, Ord)]
            struct PlacementScore {
                tier: u8,
                comm_cost: u64,
                load: usize,
                already_mem: u64,
                node_idx: usize,
                dev_idx: usize,
            }
            let mut best: Option<(PlacementScore, NodeId, DeviceKind)> = None;
            for (node_idx, node) in candidates {
                let already = used_mem.get(&node.id).copied().unwrap_or(0);
                if already.saturating_add(st.mem_required_bytes) > node.mem_bytes {
                    continue;
                }
                for (dev_idx, &dev) in node.devices.iter().enumerate() {
                    let is_gpu = matches!(dev, DeviceKind::Gpu(_));
                    let is_cpu = matches!(dev, DeviceKind::Cpu);
                    let tier = if let Some(pd) = st.pinned_device {
                        if dev != pd {
                            continue;
                        }
                        0u8
                    } else if must_cpu {
                        if is_cpu {
                            0u8
                        } else {
                            continue;
                        }
                    } else if st.prefers_gpu {
                        if is_gpu { 0u8 } else { 1u8 }
                    } else if is_cpu {
                        0u8
                    } else {
                        1u8
                    };

                    // Independent roots and parallel fanout siblings shard across
                    // distinct (node, device) slots; sole sequential consumers stay
                    // colocated when capacity allows to minimize transfer bytes.
                    let comm_cost = if is_root || (is_fanout_sibling && st.prefers_gpu && !must_cpu) {
                        0u64
                    } else if must_cpu {
                        preds.iter().fold(0u64, |acc, (src, bytes)| {
                            let p = &placed[src];
                            let step = if p.node == node.id { 0 } else { *bytes };
                            acc.saturating_add(step)
                        })
                    } else {
                        preds.iter().fold(0u64, |acc, (src, bytes)| {
                            let p = &placed[src];
                            let step = if p.node == node.id && p.device == dev {
                                0
                            } else if p.node == node.id {
                                *bytes
                            } else {
                                bytes.saturating_mul(2)
                            };
                            acc.saturating_add(step)
                        })
                    };
                    let load = dev_load.get(&(node.id, dev)).copied().unwrap_or(0);
                    let score = PlacementScore {
                        tier,
                        comm_cost,
                        load,
                        already_mem: already,
                        node_idx,
                        dev_idx,
                    };
                    if best.as_ref().is_none_or(|(b_score, _, _)| score < *b_score) {
                        best = Some((score, node.id, dev));
                    }
                }
            }
            let (_, node_id, dev) = best.ok_or_else(|| {
                format!(
                    "E_PLACEMENT_CAPACITY: no node/device fits stage {}",
                    st.name
                )
            })?;
            *used_mem.entry(node_id).or_insert(0) += st.mem_required_bytes;
            *dev_load.entry((node_id, dev)).or_insert(0) += 1;
            for (src, _) in preds {
                *children_on_dev.entry((*src, node_id, dev)).or_insert(0) += 1;
            }
            placed.insert(
                sid,
                DevicePlacement {
                    stage: sid,
                    node: node_id,
                    device: dev,
                },
            );
        }

        let mut links: BTreeMap<(NodeId, DeviceKind, NodeId, DeviceKind), u64> = BTreeMap::new();
        for e in &self.edges {
            let psrc = &placed[&e.src];
            let pdst = &placed[&e.dst];
            if psrc.node != pdst.node || psrc.device != pdst.device {
                let key = (psrc.node, psrc.device, pdst.node, pdst.device);
                let entry = links.entry(key).or_insert(0);
                *entry = entry
                    .checked_add(e.byte_len()?)
                    .ok_or_else(|| "E_GRAPH_OVERFLOW: link byte sum overflow".to_string())?;
            }
        }
        let link_report = links
            .into_iter()
            .map(|((fnid, fdev, tnid, tdev), bytes)| LinkBytes {
                from_node: fnid,
                from_device: fdev,
                to_node: tnid,
                to_device: tdev,
                inter_machine: fnid != tnid,
                bytes,
            })
            .collect();
        let placements = self
            .stages
            .iter()
            .map(|s| placed[&s.id].clone())
            .collect();
        Ok((placements, link_report))
    }
}
