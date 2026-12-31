//! Deterministic scalar executor for [`slime_mir::graph::ComputeGraph`].
//!
//! Executes every primitive operator (`Map`, `Zip`, `Filter`, `PrefixScan`,
//! `Reduce`, `Scatter`, and `RenderConsumer`) over versioned typed buffers and
//! explicit `StepBoundary` transitions using `slime-vm` as the scalar kernel engine.
//!
//! Static graph validation (including callback purity checks across packages)
//! always runs before device selection and before any node executes.

use std::collections::BTreeMap;

use slime_mir::graph::{
    select_device, BufferHandle, BufferShape, BufferValue, ComputeGraph, DeviceCapabilities,
    DeviceKind, GraphDiagnostic, GraphOp, NodeId, OverflowPolicy, ScanReduceOp, ScatterConflict,
};
use slime_mir::{Module, TrapCode};

use crate::value::Value;
use crate::vm::{Vm, VmError};

/// Host-side materialized buffer contents for one `(BufferId, BufferVersion)`.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphBufferData {
    pub shape: BufferShape,
    pub values: Vec<Value>,
}

/// Deterministically rasterized frame emitted by a `RenderConsumer` node.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

/// Execution counters collected while running a [`ComputeGraph`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphExecStats {
    pub nodes_executed: u64,
    pub elements_processed: u64,
    pub chunks_dispatched: u64,
    pub step_boundaries_crossed: u64,
}

/// Complete outcome of executing a [`ComputeGraph`] on the scalar executor.
#[derive(Clone, Debug)]
pub struct GraphExecResult {
    pub device: DeviceKind,
    pub buffers: BTreeMap<BufferHandle, GraphBufferData>,
    pub frames: BTreeMap<NodeId, RenderedFrame>,
    pub stats: GraphExecStats,
}

/// Structured failure returned by [`execute_compute_graph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphExecError {
    /// Graph failed static validation (purity, cycle, race, alias, numeric, capacity)
    /// or no candidate device satisfies the graph.
    Validation(Vec<GraphDiagnostic>),
    /// Missing external input buffer version.
    MissingInput(BufferHandle),
    /// Runtime shape mismatch (e.g. unequal zip inputs or oversized buffer).
    ShapeMismatch { node: NodeId, message: String },
    /// Duplicate scatter index under `ScatterConflict::ErrorOnDuplicate`.
    ScatterConflict { node: NodeId, index: u64 },
    /// Kernel trapped during scalar execution.
    Trap {
        node: NodeId,
        element: usize,
        code: TrapCode,
        detail: String,
    },
    /// Invalid type for a built-in scan/reduce/scatter operator.
    TypeMismatch { node: NodeId, message: String },
}

/// Validate, select a device, and deterministically execute `graph` over `inputs`.
pub fn execute_compute_graph(
    graph: &ComputeGraph,
    mir: &Module,
    mut inputs: BTreeMap<BufferHandle, GraphBufferData>,
    candidates: &[DeviceCapabilities],
) -> Result<GraphExecResult, GraphExecError> {
    // Purity & graph safety always run BEFORE device selection.
    let validated = select_device(graph, mir, candidates).map_err(GraphExecError::Validation)?;
    let device = validated.device.unwrap_or(DeviceKind::Scalar);
    let dev_caps = candidates
        .iter()
        .find(|d| d.kind == device)
        .cloned()
        .unwrap_or_else(DeviceCapabilities::scalar);

    for ext in &graph.external_inputs {
        if !inputs.contains_key(ext) {
            return Err(GraphExecError::MissingInput(*ext));
        }
    }

    let chunk_limit = match graph.max_chunk_elements {
        Some(lim) if lim > 0 => lim.min(dev_caps.max_dispatch_elements.max(1)),
        _ => dev_caps.max_dispatch_elements.max(1),
    } as usize;

    let mut stats = GraphExecStats::default();
    let mut frames = BTreeMap::new();
    let mut vm = Vm::new(mir);
    let mut current_step = None;

    for nid in &validated.order {
        let node = &graph.nodes[nid.index()];
        // Apply step boundaries entering `node.step`.
        if current_step != Some(node.step) {
            for sb in &graph.step_boundaries {
                if sb.to_step == node.step {
                    for &(src, dst) in &sb.carried {
                        let data = inputs
                            .get(&src)
                            .cloned()
                            .ok_or(GraphExecError::MissingInput(src))?;
                        inputs.insert(dst, data);
                    }
                    stats.step_boundaries_crossed += 1;
                }
            }
            current_step = Some(node.step);
        }

        let out_handle = node.outputs.first().map(|e| e.buffer);
        match &node.op {
            GraphOp::Map {
                kernel,
                input,
                uniforms,
            } => {
                let data = inputs
                    .get(input)
                    .ok_or(GraphExecError::MissingInput(*input))?
                    .clone();
                let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
                let n = data.values.len();
                let mut out = Vec::with_capacity(n);
                let mut start = 0usize;
                while start < n || (n == 0 && start == 0) {
                    let end = (start + chunk_limit).min(n);
                    stats.chunks_dispatched += 1;
                    for (i, item) in data.values[start..end].iter().enumerate() {
                        let mut args = Vec::with_capacity(1 + uvals.len());
                        args.push(item.clone());
                        args.extend(uvals.iter().cloned());
                        let res = call_vm(&mut vm, *kernel, args, node.id, start + i)?;
                        out.push(res);
                    }
                    if n == 0 {
                        break;
                    }
                    start = end;
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Dense1D(out.len() as u64),
                            values: out,
                        },
                    );
                }
            }
            GraphOp::Zip {
                kernel,
                inputs: zip_inputs,
                uniforms,
            } => {
                let mut bufs = Vec::with_capacity(zip_inputs.len());
                for h in zip_inputs {
                    bufs.push(
                        inputs
                            .get(h)
                            .ok_or(GraphExecError::MissingInput(*h))?
                            .clone(),
                    );
                }
                let n = bufs[0].values.len();
                for (bi, b) in bufs.iter().enumerate().skip(1) {
                    if b.values.len() != n {
                        return Err(GraphExecError::ShapeMismatch {
                            node: node.id,
                            message: format!(
                                "zip input {bi} length {} mismatches input 0 length {n}",
                                b.values.len()
                            ),
                        });
                    }
                }
                let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
                let mut out = Vec::with_capacity(n);
                let mut start = 0usize;
                while start < n || (n == 0 && start == 0) {
                    let end = (start + chunk_limit).min(n);
                    stats.chunks_dispatched += 1;
                    for i in start..end {
                        let mut args = Vec::with_capacity(bufs.len() + uvals.len());
                        for b in &bufs {
                            args.push(b.values[i].clone());
                        }
                        args.extend(uvals.iter().cloned());
                        let res = call_vm(&mut vm, *kernel, args, node.id, i)?;
                        out.push(res);
                    }
                    if n == 0 {
                        break;
                    }
                    start = end;
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Dense1D(out.len() as u64),
                            values: out,
                        },
                    );
                }
            }
            GraphOp::Filter {
                predicate,
                input,
                stable: _,
                uniforms,
            } => {
                let data = inputs
                    .get(input)
                    .ok_or(GraphExecError::MissingInput(*input))?
                    .clone();
                let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
                let n = data.values.len();
                let mut keep = Vec::with_capacity(n);
                let mut start = 0usize;
                while start < n || (n == 0 && start == 0) {
                    let end = (start + chunk_limit).min(n);
                    stats.chunks_dispatched += 1;
                    for (i, item) in data.values[start..end].iter().enumerate() {
                        let mut args = Vec::with_capacity(1 + uvals.len());
                        args.push(item.clone());
                        args.extend(uvals.iter().cloned());
                        match call_vm(&mut vm, *predicate, args, node.id, start + i)? {
                            Value::Bool(b) => keep.push(b),
                            other => {
                                return Err(GraphExecError::TypeMismatch {
                                    node: node.id,
                                    message: format!("filter predicate returned {other:?}, expected bool"),
                                });
                            }
                        }
                    }
                    if n == 0 {
                        break;
                    }
                    start = end;
                }
                // Stable compaction via exclusive prefix scan.
                let mut prefix = 0usize;
                let mut positions = Vec::with_capacity(n);
                for &k in &keep {
                    positions.push(prefix);
                    if k {
                        prefix += 1;
                    }
                }
                let mut out = vec![Value::Unit; prefix];
                for ((item, k), pos) in data.values.into_iter().zip(keep).zip(positions) {
                    if k {
                        out[pos] = item;
                    }
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Dense1D(out.len() as u64),
                            values: out,
                        },
                    );
                }
            }
            GraphOp::PrefixScan {
                input,
                op,
                exclusive,
                identity,
            } => {
                let data = inputs
                    .get(input)
                    .ok_or(GraphExecError::MissingInput(*input))?
                    .clone();
                let mut acc = buffer_val_to_vm(identity);
                let n = data.values.len();
                let mut out = Vec::with_capacity(n);
                stats.chunks_dispatched += n.div_ceil(chunk_limit).max(1) as u64;
                for (i, v) in data.values.into_iter().enumerate() {
                    if *exclusive {
                        out.push(acc.clone());
                        acc = apply_scan_op(&mut vm, *op, node.numeric.overflow, acc, v, node.id, i)?;
                    } else {
                        acc = apply_scan_op(&mut vm, *op, node.numeric.overflow, acc, v, node.id, i)?;
                        out.push(acc.clone());
                    }
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Dense1D(out.len() as u64),
                            values: out,
                        },
                    );
                }
            }
            GraphOp::Reduce {
                input,
                op,
                identity,
            } => {
                let data = inputs
                    .get(input)
                    .ok_or(GraphExecError::MissingInput(*input))?
                    .clone();
                let mut acc = buffer_val_to_vm(identity);
                let n = data.values.len();
                stats.chunks_dispatched += n.div_ceil(chunk_limit).max(1) as u64;
                for (i, v) in data.values.into_iter().enumerate() {
                    acc = apply_scan_op(&mut vm, *op, node.numeric.overflow, acc, v, node.id, i)?;
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Scalar,
                            values: vec![acc],
                        },
                    );
                }
            }
            GraphOp::Scatter {
                values,
                indices,
                target_len,
                conflict,
                identity,
            } => {
                let val_buf = inputs
                    .get(values)
                    .ok_or(GraphExecError::MissingInput(*values))?
                    .clone();
                let idx_buf = inputs
                    .get(indices)
                    .ok_or(GraphExecError::MissingInput(*indices))?
                    .clone();
                if val_buf.values.len() != idx_buf.values.len() {
                    return Err(GraphExecError::ShapeMismatch {
                        node: node.id,
                        message: format!(
                            "scatter values length {} mismatches indices length {}",
                            val_buf.values.len(),
                            idx_buf.values.len()
                        ),
                    });
                }
                let tlen = *target_len as usize;
                let init_val = identity
                    .as_ref()
                    .map(buffer_val_to_vm)
                    .unwrap_or(Value::Unit);
                let mut out = vec![init_val; tlen];
                let mut written = vec![false; tlen];
                let n = val_buf.values.len();
                stats.chunks_dispatched += n.div_ceil(chunk_limit).max(1) as u64;
                for (i, (v, idx_v)) in val_buf
                    .values
                    .into_iter()
                    .zip(idx_buf.values)
                    .enumerate()
                {
                    let idx = match idx_v {
                        Value::U32(u) => usize::try_from(u).ok(),
                        Value::U64(u) => usize::try_from(u).ok(),
                        Value::I32(k) if k >= 0 => usize::try_from(k).ok(),
                        Value::I64(k) if k >= 0 => usize::try_from(k).ok(),
                        _ => None,
                    }
                    .filter(|&k| k < tlen)
                    .ok_or_else(|| GraphExecError::Trap {
                        node: node.id,
                        element: i,
                        code: TrapCode::OutOfBounds,
                        detail: format!("scatter index {idx_v:?} out of bounds for target_len {tlen}"),
                    })?;
                    match conflict {
                        ScatterConflict::ErrorOnDuplicate => {
                            if written[idx] {
                                return Err(GraphExecError::ScatterConflict {
                                    node: node.id,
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
                            if !written[idx] && identity.is_none() {
                                out[idx] = v;
                            } else {
                                out[idx] = apply_scan_op(
                                    &mut vm,
                                    ScanReduceOp::Add,
                                    node.numeric.overflow,
                                    out[idx].clone(),
                                    v,
                                    node.id,
                                    i,
                                )?;
                            }
                            written[idx] = true;
                        }
                        ScatterConflict::Min => {
                            if !written[idx] && identity.is_none() {
                                out[idx] = v;
                            } else {
                                out[idx] = apply_scan_op(
                                    &mut vm,
                                    ScanReduceOp::Min,
                                    node.numeric.overflow,
                                    out[idx].clone(),
                                    v,
                                    node.id,
                                    i,
                                )?;
                            }
                            written[idx] = true;
                        }
                        ScatterConflict::Max => {
                            if !written[idx] && identity.is_none() {
                                out[idx] = v;
                            } else {
                                out[idx] = apply_scan_op(
                                    &mut vm,
                                    ScanReduceOp::Max,
                                    node.numeric.overflow,
                                    out[idx].clone(),
                                    v,
                                    node.id,
                                    i,
                                )?;
                            }
                            written[idx] = true;
                        }
                    }
                }
                stats.elements_processed += n as u64;
                if let Some(h) = out_handle {
                    inputs.insert(
                        h,
                        GraphBufferData {
                            shape: BufferShape::Dense1D(out.len() as u64),
                            values: out,
                        },
                    );
                }
            }
            GraphOp::RenderConsumer {
                vertex,
                fragment,
                vertices,
                uniforms,
                width,
                height,
            } => {
                let data = inputs
                    .get(vertices)
                    .ok_or(GraphExecError::MissingInput(*vertices))?
                    .clone();
                let uvals: Vec<Value> = uniforms.iter().map(buffer_val_to_vm).collect();
                let w = *width as usize;
                let h = *height as usize;
                let mut pixels = vec![[0.0f32; 4]; w * h];
                stats.chunks_dispatched += data.values.len().div_ceil(chunk_limit).max(1) as u64;
                for (i, v) in data.values.iter().enumerate() {
                    let mut vargs = Vec::with_capacity(1 + uvals.len());
                    vargs.push(v.clone());
                    vargs.extend(uvals.iter().cloned());
                    let vout = call_vm(&mut vm, *vertex, vargs, node.id, i)?;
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
                        let px = (((ndc_x + 1.0) * 0.5) * (w.saturating_sub(1) as f32))
                            .round() as usize;
                        let py = (((1.0 - ndc_y) * 0.5) * (h.saturating_sub(1) as f32))
                            .round() as usize;
                        let mut fargs = Vec::with_capacity(1 + uvals.len());
                        fargs.push(varying);
                        fargs.extend(uvals.iter().cloned());
                        let fout = call_vm(&mut vm, *fragment, fargs, node.id, i)?;
                        if let Value::Vec4(rgba) = fout {
                            pixels[py * w + px] = rgba;
                        }
                    }
                }
                stats.elements_processed += data.values.len() as u64;
                if let Some(oh) = out_handle {
                    inputs.insert(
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
                    node.id,
                    RenderedFrame {
                        width: *width,
                        height: *height,
                        pixels,
                    },
                );
            }
        }
        stats.nodes_executed += 1;
    }

    Ok(GraphExecResult {
        device,
        buffers: inputs,
        frames,
        stats,
    })
}

pub(crate) fn call_vm(
    vm: &mut Vm<'_>,
    func: slime_mir::FuncId,
    args: Vec<Value>,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    let mut caps = crate::caps::NullCapabilities;
    vm.call(func, args, &mut caps, None).map_err(|err| {
        let code = match &err {
            VmError::Trap { code, .. } => *code,
            _ => TrapCode::Panic,
        };
        GraphExecError::Trap {
            node,
            element,
            code,
            detail: format!("{err:?}"),
        }
    })
}

fn apply_int_overflow_i32(
    x: i32,
    y: i32,
    policy: OverflowPolicy,
    is_mul: bool,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    let r = match (policy, is_mul) {
        (OverflowPolicy::CheckedTrap, false) => x.checked_add(y),
        (OverflowPolicy::CheckedTrap, true) => x.checked_mul(y),
        (OverflowPolicy::Wrapping, false) => Some(x.wrapping_add(y)),
        (OverflowPolicy::Wrapping, true) => Some(x.wrapping_mul(y)),
        (OverflowPolicy::Saturating, false) => Some(x.saturating_add(y)),
        (OverflowPolicy::Saturating, true) => Some(x.saturating_mul(y)),
    };
    r.map(Value::I32).ok_or(GraphExecError::Trap {
        node,
        element,
        code: TrapCode::IntegerOverflow,
        detail: if is_mul { "i32 overflow in mul".into() } else { "i32 overflow in add".into() },
    })
}

fn apply_int_overflow_u32(
    x: u32,
    y: u32,
    policy: OverflowPolicy,
    is_mul: bool,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    let r = match (policy, is_mul) {
        (OverflowPolicy::CheckedTrap, false) => x.checked_add(y),
        (OverflowPolicy::CheckedTrap, true) => x.checked_mul(y),
        (OverflowPolicy::Wrapping, false) => Some(x.wrapping_add(y)),
        (OverflowPolicy::Wrapping, true) => Some(x.wrapping_mul(y)),
        (OverflowPolicy::Saturating, false) => Some(x.saturating_add(y)),
        (OverflowPolicy::Saturating, true) => Some(x.saturating_mul(y)),
    };
    r.map(Value::U32).ok_or(GraphExecError::Trap {
        node,
        element,
        code: TrapCode::IntegerOverflow,
        detail: if is_mul { "u32 overflow in mul".into() } else { "u32 overflow in add".into() },
    })
}

fn apply_int_overflow_i64(
    x: i64,
    y: i64,
    policy: OverflowPolicy,
    is_mul: bool,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    let r = match (policy, is_mul) {
        (OverflowPolicy::CheckedTrap, false) => x.checked_add(y),
        (OverflowPolicy::CheckedTrap, true) => x.checked_mul(y),
        (OverflowPolicy::Wrapping, false) => Some(x.wrapping_add(y)),
        (OverflowPolicy::Wrapping, true) => Some(x.wrapping_mul(y)),
        (OverflowPolicy::Saturating, false) => Some(x.saturating_add(y)),
        (OverflowPolicy::Saturating, true) => Some(x.saturating_mul(y)),
    };
    r.map(Value::I64).ok_or(GraphExecError::Trap {
        node,
        element,
        code: TrapCode::IntegerOverflow,
        detail: if is_mul { "i64 overflow in mul".into() } else { "i64 overflow in add".into() },
    })
}

fn apply_int_overflow_u64(
    x: u64,
    y: u64,
    policy: OverflowPolicy,
    is_mul: bool,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    let r = match (policy, is_mul) {
        (OverflowPolicy::CheckedTrap, false) => x.checked_add(y),
        (OverflowPolicy::CheckedTrap, true) => x.checked_mul(y),
        (OverflowPolicy::Wrapping, false) => Some(x.wrapping_add(y)),
        (OverflowPolicy::Wrapping, true) => Some(x.wrapping_mul(y)),
        (OverflowPolicy::Saturating, false) => Some(x.saturating_add(y)),
        (OverflowPolicy::Saturating, true) => Some(x.saturating_mul(y)),
    };
    r.map(Value::U64).ok_or(GraphExecError::Trap {
        node,
        element,
        code: TrapCode::IntegerOverflow,
        detail: if is_mul { "u64 overflow in mul".into() } else { "u64 overflow in add".into() },
    })
}

pub(crate) fn apply_scan_op(
    vm: &mut Vm<'_>,
    op: ScanReduceOp,
    overflow: OverflowPolicy,
    a: Value,
    b: Value,
    node: NodeId,
    element: usize,
) -> Result<Value, GraphExecError> {
    if let ScanReduceOp::Custom(fid) = op {
        return call_vm(vm, fid, vec![a, b], node, element);
    }
    match (a, b, op) {
        (Value::I32(x), Value::I32(y), ScanReduceOp::Add) => {
            apply_int_overflow_i32(x, y, overflow, false, node, element)
        }
        (Value::I32(x), Value::I32(y), ScanReduceOp::Mul) => {
            apply_int_overflow_i32(x, y, overflow, true, node, element)
        }
        (Value::I32(x), Value::I32(y), ScanReduceOp::Min) => Ok(Value::I32(x.min(y))),
        (Value::I32(x), Value::I32(y), ScanReduceOp::Max) => Ok(Value::I32(x.max(y))),
        (Value::I32(x), Value::I32(y), ScanReduceOp::BitAnd) => Ok(Value::I32(x & y)),
        (Value::I32(x), Value::I32(y), ScanReduceOp::BitOr) => Ok(Value::I32(x | y)),
        (Value::I32(x), Value::I32(y), ScanReduceOp::BitXor) => Ok(Value::I32(x ^ y)),
        (Value::U32(x), Value::U32(y), ScanReduceOp::Add) => {
            apply_int_overflow_u32(x, y, overflow, false, node, element)
        }
        (Value::U32(x), Value::U32(y), ScanReduceOp::Mul) => {
            apply_int_overflow_u32(x, y, overflow, true, node, element)
        }
        (Value::U32(x), Value::U32(y), ScanReduceOp::Min) => Ok(Value::U32(x.min(y))),
        (Value::U32(x), Value::U32(y), ScanReduceOp::Max) => Ok(Value::U32(x.max(y))),
        (Value::U32(x), Value::U32(y), ScanReduceOp::BitAnd) => Ok(Value::U32(x & y)),
        (Value::U32(x), Value::U32(y), ScanReduceOp::BitOr) => Ok(Value::U32(x | y)),
        (Value::U32(x), Value::U32(y), ScanReduceOp::BitXor) => Ok(Value::U32(x ^ y)),
        (Value::I64(x), Value::I64(y), ScanReduceOp::Add) => {
            apply_int_overflow_i64(x, y, overflow, false, node, element)
        }
        (Value::I64(x), Value::I64(y), ScanReduceOp::Mul) => {
            apply_int_overflow_i64(x, y, overflow, true, node, element)
        }
        (Value::I64(x), Value::I64(y), ScanReduceOp::Min) => Ok(Value::I64(x.min(y))),
        (Value::I64(x), Value::I64(y), ScanReduceOp::Max) => Ok(Value::I64(x.max(y))),
        (Value::I64(x), Value::I64(y), ScanReduceOp::BitAnd) => Ok(Value::I64(x & y)),
        (Value::I64(x), Value::I64(y), ScanReduceOp::BitOr) => Ok(Value::I64(x | y)),
        (Value::I64(x), Value::I64(y), ScanReduceOp::BitXor) => Ok(Value::I64(x ^ y)),
        (Value::U64(x), Value::U64(y), ScanReduceOp::Add) => {
            apply_int_overflow_u64(x, y, overflow, false, node, element)
        }
        (Value::U64(x), Value::U64(y), ScanReduceOp::Mul) => {
            apply_int_overflow_u64(x, y, overflow, true, node, element)
        }
        (Value::U64(x), Value::U64(y), ScanReduceOp::Min) => Ok(Value::U64(x.min(y))),
        (Value::U64(x), Value::U64(y), ScanReduceOp::Max) => Ok(Value::U64(x.max(y))),
        (Value::U64(x), Value::U64(y), ScanReduceOp::BitAnd) => Ok(Value::U64(x & y)),
        (Value::U64(x), Value::U64(y), ScanReduceOp::BitOr) => Ok(Value::U64(x | y)),
        (Value::U64(x), Value::U64(y), ScanReduceOp::BitXor) => Ok(Value::U64(x ^ y)),
        (Value::F32(x), Value::F32(y), ScanReduceOp::Add) => Ok(Value::F32(x + y)),
        (Value::F32(x), Value::F32(y), ScanReduceOp::Mul) => Ok(Value::F32(x * y)),
        (Value::F32(x), Value::F32(y), ScanReduceOp::Min) => Ok(Value::F32(x.min(y))),
        (Value::F32(x), Value::F32(y), ScanReduceOp::Max) => Ok(Value::F32(x.max(y))),
        (Value::F64(x), Value::F64(y), ScanReduceOp::Add) => Ok(Value::F64(x + y)),
        (Value::F64(x), Value::F64(y), ScanReduceOp::Mul) => Ok(Value::F64(x * y)),
        (Value::F64(x), Value::F64(y), ScanReduceOp::Min) => Ok(Value::F64(x.min(y))),
        (Value::F64(x), Value::F64(y), ScanReduceOp::Max) => Ok(Value::F64(x.max(y))),
        (x, y, _) => Err(GraphExecError::TypeMismatch {
            node,
            message: format!("incompatible values ({x:?}, {y:?}) for operator {op:?}"),
        }),
    }
}

pub(crate) fn buffer_val_to_vm(v: &BufferValue) -> Value {
    match v {
        BufferValue::Unit => Value::Unit,
        BufferValue::Bool(b) => Value::Bool(*b),
        BufferValue::I32(x) => Value::I32(*x),
        BufferValue::I64(x) => Value::I64(*x),
        BufferValue::U32(x) => Value::U32(*x),
        BufferValue::U64(x) => Value::U64(*x),
        BufferValue::F32(x) => Value::F32(*x),
        BufferValue::F64(x) => Value::F64(*x),
        BufferValue::Vec2(x) => Value::Vec2(*x),
        BufferValue::Vec3(x) => Value::Vec3(*x),
        BufferValue::Vec4(x) => Value::Vec4(*x),
    }
}
