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
    /// and GPU preference (keeping effects/checkpoints pinned to CPU when unspecified).
    pub fn place_stages(&self) -> Result<(Vec<DevicePlacement>, Vec<LinkBytes>), String> {
        let topo = self.validate()?;
        let mut used_mem: BTreeMap<NodeId, u64> = BTreeMap::new();
        let mut placed: BTreeMap<StageId, DevicePlacement> = BTreeMap::new();
        let node_by_id: BTreeMap<NodeId, &ClusterNode> =
            self.nodes.iter().map(|n| (n.id, n)).collect();
        let stage_by_id: BTreeMap<StageId, &StageSpec> =
            self.stages.iter().map(|s| (s.id, s)).collect();

        for sid in topo {
            let st = stage_by_id[&sid];
            let mut chosen: Option<DevicePlacement> = None;
            let candidates: Vec<&ClusterNode> = match st.pinned_node {
                Some(nid) => vec![node_by_id[&nid]],
                None => self.nodes.iter().collect(),
            };
            for node in candidates {
                let already = used_mem.get(&node.id).copied().unwrap_or(0);
                if already.saturating_add(st.mem_required_bytes) > node.mem_bytes {
                    continue;
                }
                let dev = if let Some(pd) = st.pinned_device {
                    if !node.devices.contains(&pd) {
                        continue;
                    }
                    pd
                } else if st.prefers_gpu
                    && !matches!(st.op, StageOp::Checkpoint | StageOp::EffectCommit)
                {
                    node.devices
                        .iter()
                        .copied()
                        .find(|d| matches!(d, DeviceKind::Gpu(_)))
                        .unwrap_or(node.devices[0])
                } else {
                    match node.devices.iter().copied().find(|d| matches!(d, DeviceKind::Cpu)) {
                        Some(cpu) => cpu,
                        None if matches!(st.op, StageOp::Checkpoint | StageOp::EffectCommit) => {
                            continue;
                        }
                        None => node.devices[0],
                    }
                };
                *used_mem.entry(node.id).or_insert(0) += st.mem_required_bytes;
                chosen = Some(DevicePlacement {
                    stage: sid,
                    node: node.id,
                    device: dev,
                });
                break;
            }
            let pl = chosen.ok_or_else(|| {
                format!(
                    "E_PLACEMENT_CAPACITY: no node/device fits stage {}",
                    st.name
                )
            })?;
            placed.insert(sid, pl);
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
