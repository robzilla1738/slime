//! Recover a checked graph stage across deterministic tile boundaries.
//!
//! The caller owns immutable inputs for the lifetime of the checkpoint.
//! Submit only the ranges issued by this stage, to private output buffers.
//! Return readbacks through `complete` and device-loss notifications through
//! `device_lost` on the owning thread. Neither operation publishes effects.
//! Only the unique successful `publish` transfers the result to a consumer.
//! Stateful stages (`Filter`, `PrefixScan`, `Reduce`, and `Scatter`) commit
//! contiguous prefixes strictly in element order so mid-stage recovery matches
//! uninterrupted execution bit-for-bit.

use crate::compute_graph::{
    apply_scan_op, buffer_val_to_vm, call_vm, GraphBufferData, GraphExecError,
};
use crate::{Value, Vm};
use slime_gpu::{GpuError, GpuErrorKind};
use slime_mir::graph::{
    select_device, validate_compute_graph, BufferHandle, BufferShape, BufferValue, ComputeGraph,
    DeviceCapabilities, DeviceKind, GraphOp, NodeId, OverflowPolicy, PurityContract, ScanReduceOp,
    ScatterConflict,
};
use slime_mir::{layout::type_size_align, types::LayoutRule, FuncId, Module, TrapCode, Type};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct RecoveryPolicy {
    /// Only the first device is permitted, including at the publication fence.
    pub pinned: bool,
    /// Logical bytes of retained inputs, uniforms and private output values.
    /// Driver-side buffers and copies remain subject to the device budget.
    pub max_checkpoint_bytes: usize,
    pub tile_elements: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    Execution(GraphExecError),
    InvalidBoundary,
    InvalidInput,
    InvalidCompletion,
    Device(GpuErrorKind, String),
    Budget { needed: usize, limit: usize },
    Allocation,
    NoDevice,
    PinnedLoss,
    NotScalar,
    Busy,
    Incomplete,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Saved,
    Recovered,
    Stale,
}

/// An unforgeable identity shared only by one stage on one device generation.
/// A queued callback keeps the old identity alive, even after device reuse.
#[derive(Clone, Debug)]
pub struct Generation(Arc<()>);

#[derive(Clone, Debug)]
pub struct Tile {
    generation: Generation,
    range: Range<usize>,
}

impl Tile {
    /// Global element indices, retained across changes to the device's tile cap.
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }
}

enum StageKind<'a> {
    MapZip {
        kernel: FuncId,
        uniforms: &'a [BufferValue],
    },
    Filter {
        predicate: FuncId,
        uniforms: &'a [BufferValue],
        keep: Vec<bool>,
    },
    PrefixScan {
        op: ScanReduceOp,
        exclusive: bool,
        overflow: OverflowPolicy,
        acc: Value,
    },
    Reduce {
        op: ScanReduceOp,
        overflow: OverflowPolicy,
        acc: Value,
    },
    Scatter {
        target_len: usize,
        conflict: ScatterConflict,
        overflow: OverflowPolicy,
        has_identity: bool,
        written: Vec<bool>,
    },
}

pub struct Checkpoint<'a> {
    mir: &'a Module,
    node: NodeId,
    kind: StageKind<'a>,
    inputs: Vec<&'a [Value]>,
    output_type: &'a Type,
    shape: BufferShape,
    len: usize,
    cursor: usize,
    tile_cap: usize,
    pinned: bool,
    devices: Vec<&'a DeviceCapabilities>,
    route: usize,
    generation: Generation,
    pending: Option<Range<usize>>,
    staged: Option<Vec<Value>>,
}

fn is_supported_flat_type(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit
            | Type::Bool
            | Type::U32
            | Type::I32
            | Type::I64
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
            | Type::Mat4
    )
}

fn flat_value(value: &Value, ty: &Type) -> bool {
    matches!(
        (value, ty),
        (Value::Unit, Type::Unit)
            | (Value::Bool(_), Type::Bool)
            | (Value::I32(_), Type::I32)
            | (Value::I64(_), Type::I64)
            | (Value::U32(_), Type::U32)
            | (Value::U64(_), Type::U64)
            | (Value::F32(_), Type::F32)
            | (Value::F64(_), Type::F64)
            | (Value::Vec2(_), Type::Vec2)
            | (Value::Vec3(_), Type::Vec3)
            | (Value::Vec4(_), Type::Vec4)
            | (Value::Mat4(_), Type::Mat4)
    )
}

fn scatter_index(value: &Value, target_len: usize, node: NodeId, element: usize) -> Result<usize, GraphExecError> {
    match value {
        Value::U32(u) => usize::try_from(*u).ok(),
        Value::U64(u) => usize::try_from(*u).ok(),
        Value::I32(k) if *k >= 0 => usize::try_from(*k).ok(),
        Value::I64(k) if *k >= 0 => usize::try_from(*k).ok(),
        _ => None,
    }
    .filter(|&k| k < target_len)
    .ok_or_else(|| GraphExecError::Trap {
        node,
        element,
        code: TrapCode::OutOfBounds,
        detail: format!("scatter index {value:?} out of bounds for target_len {target_len}"),
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_scatter_entry(
    vm: &mut Vm<'_>,
    node: NodeId,
    element: usize,
    val: Value,
    idx_v: &Value,
    target_len: usize,
    conflict: ScatterConflict,
    overflow: OverflowPolicy,
    has_identity: bool,
    out: &mut [Value],
    written: &mut [bool],
) -> Result<(), GraphExecError> {
    let idx = scatter_index(idx_v, target_len, node, element)?;
    match conflict {
        ScatterConflict::ErrorOnDuplicate => {
            if written[idx] {
                return Err(GraphExecError::ScatterConflict {
                    node,
                    index: idx as u64,
                });
            }
            out[idx] = val;
        }
        ScatterConflict::KeepFirst => {
            if !written[idx] {
                out[idx] = val;
            }
        }
        ScatterConflict::KeepLast => {
            out[idx] = val;
        }
        ScatterConflict::Sum => {
            out[idx] = if !written[idx] && !has_identity {
                val
            } else {
                apply_scan_op(vm, ScanReduceOp::Add, overflow, out[idx].clone(), val, node, element)?
            };
        }
        ScatterConflict::Min => {
            out[idx] = if !written[idx] && !has_identity {
                val
            } else {
                apply_scan_op(vm, ScanReduceOp::Min, overflow, out[idx].clone(), val, node, element)?
            };
        }
        ScatterConflict::Max => {
            out[idx] = if !written[idx] && !has_identity {
                val
            } else {
                apply_scan_op(vm, ScanReduceOp::Max, overflow, out[idx].clone(), val, node, element)?
            };
        }
    }
    written[idx] = true;
    Ok(())
}

fn validate_shape_len(shape: &BufferShape, len: usize) -> bool {
    match shape {
        BufferShape::Dynamic1D { max_len } => max_len.is_none_or(|n| len as u64 <= n),
        _ => shape.element_count() == Some(len as u64),
    }
}

impl<'a> Checkpoint<'a> {
    /// Validate the entire graph (including transitive callback effects), then
    /// capture one stage and its exact buffer versions. The caller orders
    /// candidates by preference. An incapable target cannot be a fallback.
    pub fn new(
        graph: &'a ComputeGraph,
        mir: &'a Module,
        node: NodeId,
        buffers: &'a BTreeMap<BufferHandle, GraphBufferData>,
        candidates: &'a [DeviceCapabilities],
        policy: RecoveryPolicy,
    ) -> Result<Self, RecoveryError> {
        use RecoveryError::{InvalidBoundary, InvalidInput};
        validate_compute_graph(graph, mir)
            .map_err(|e| RecoveryError::Execution(GraphExecError::Validation(e)))?;
        let stage = graph.nodes.get(node.index()).ok_or(InvalidBoundary)?;
        if stage.id != node || stage.purity != PurityContract::Pure || stage.outputs.len() != 1 {
            return Err(InvalidBoundary);
        }
        let tile_cap = policy.tile_elements.min(
            usize::try_from(graph.max_chunk_elements.unwrap_or(u64::MAX)).unwrap_or(usize::MAX),
        );
        if tile_cap == 0 {
            return Err(InvalidBoundary);
        }
        let declaration = |h: BufferHandle| graph.buffers.get(h.id.index()).ok_or(InvalidBoundary);
        let lookup = |h: BufferHandle| {
            buffers
                .get(&h)
                .ok_or(RecoveryError::Execution(GraphExecError::MissingInput(h)))
        };
        let out_handle = stage.outputs[0].buffer;
        let out_decl = declaration(out_handle)?;
        let output_type = &out_decl.elem_ty;
        if !is_supported_flat_type(output_type) {
            return Err(InvalidBoundary);
        }

        let validate_kernel = |fid: FuncId, expected_args: usize, uniforms: &[BufferValue], ret: &Type| -> Result<Vec<Type>, RecoveryError> {
            let func = mir.functions.get(fid.index()).ok_or(InvalidBoundary)?;
            let params = func.locals.get(..func.param_count).ok_or(InvalidBoundary)?;
            if &func.ret_ty != ret
                || params.len() != expected_args + uniforms.len()
                || uniforms
                    .iter()
                    .zip(&params[expected_args..])
                    .any(|(value, param)| !flat_value(&buffer_val_to_vm(value), &param.ty))
            {
                return Err(InvalidBoundary);
            }
            Ok(params[..expected_args].iter().map(|p| p.ty.clone()).collect())
        };

        let validate_scan_op = |op: ScanReduceOp, ty: &Type| -> Result<(), RecoveryError> {
            if let ScanReduceOp::Custom(fid) = op {
                let param_tys = validate_kernel(fid, 2, &[], ty)?;
                if param_tys[0] != *ty || param_tys[1] != *ty {
                    return Err(InvalidBoundary);
                }
            }
            Ok(())
        };

        struct StagePlan<'b> {
            sources: Vec<BufferHandle>,
            param_tys: Vec<Type>,
            kind: StageKind<'b>,
            len: usize,
            out_binding_len: usize,
            bytes: usize,
            staged_cap: usize,
            staged_init: Option<Vec<Value>>,
            shape: BufferShape,
        }

        let StagePlan {
            sources,
            param_tys,
            kind,
            len,
            out_binding_len,
            bytes,
            staged_cap,
            staged_init,
            shape,
        } = match &stage.op {
            GraphOp::Map { kernel, input, uniforms } => {
                let ptys = validate_kernel(*kernel, 1, uniforms, output_type)?;
                let n = lookup(*input)?.values.len();
                if !validate_shape_len(&stage.shape, n) || !validate_shape_len(&out_decl.shape, n) {
                    return Err(InvalidInput);
                }
                let bytes = 2usize
                    .checked_mul(n)
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .and_then(|c| c.checked_add(std::mem::size_of_val(uniforms.as_slice())))
                    .ok_or(RecoveryError::Allocation)?;
                let sh = match stage.shape {
                    BufferShape::Dynamic1D { .. } => BufferShape::Dense1D(n as u64),
                    _ => stage.shape.clone(),
                };
                StagePlan {
                    sources: vec![*input],
                    param_tys: ptys,
                    kind: StageKind::MapZip { kernel: *kernel, uniforms },
                    len: n,
                    out_binding_len: n,
                    bytes,
                    staged_cap: n,
                    staged_init: None,
                    shape: sh,
                }
            }
            GraphOp::Zip { kernel, inputs, uniforms } => {
                if inputs.is_empty() {
                    return Err(InvalidBoundary);
                }
                let ptys = validate_kernel(*kernel, inputs.len(), uniforms, output_type)?;
                let n = lookup(inputs[0])?.values.len();
                if !validate_shape_len(&stage.shape, n) || !validate_shape_len(&out_decl.shape, n) {
                    return Err(InvalidInput);
                }
                let bytes = inputs
                    .len()
                    .checked_add(1)
                    .and_then(|c| c.checked_mul(n))
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .and_then(|c| c.checked_add(std::mem::size_of_val(uniforms.as_slice())))
                    .ok_or(RecoveryError::Allocation)?;
                let sh = match stage.shape {
                    BufferShape::Dynamic1D { .. } => BufferShape::Dense1D(n as u64),
                    _ => stage.shape.clone(),
                };
                StagePlan {
                    sources: inputs.clone(),
                    param_tys: ptys,
                    kind: StageKind::MapZip { kernel: *kernel, uniforms },
                    len: n,
                    out_binding_len: n,
                    bytes,
                    staged_cap: n,
                    staged_init: None,
                    shape: sh,
                }
            }
            GraphOp::Filter { predicate, input, stable: _, uniforms } => {
                let in_ty = declaration(*input)?.elem_ty.clone();
                if &in_ty != output_type {
                    return Err(InvalidBoundary);
                }
                let ptys = validate_kernel(*predicate, 1, uniforms, &Type::Bool)?;
                let n = lookup(*input)?.values.len();
                if !validate_shape_len(&stage.shape, n) {
                    return Err(InvalidInput);
                }
                let out_ok = match out_decl.shape {
                    BufferShape::Dynamic1D { max_len } => max_len.is_none_or(|m| n as u64 <= m),
                    BufferShape::Dense1D(m) => n as u64 <= m,
                    _ => false,
                };
                if !out_ok {
                    return Err(InvalidInput);
                }
                let bytes = 2usize
                    .checked_mul(n)
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .and_then(|c| c.checked_add(n.checked_mul(size_of::<bool>())?))
                    .and_then(|c| c.checked_add(std::mem::size_of_val(uniforms.as_slice())))
                    .ok_or(RecoveryError::Allocation)?;
                let mut keep = Vec::new();
                keep.try_reserve_exact(n).map_err(|_| RecoveryError::Allocation)?;
                StagePlan {
                    sources: vec![*input],
                    param_tys: ptys,
                    kind: StageKind::Filter { predicate: *predicate, uniforms, keep },
                    len: n,
                    out_binding_len: n,
                    bytes,
                    staged_cap: n,
                    staged_init: None,
                    shape: BufferShape::Dense1D(0),
                }
            }
            GraphOp::PrefixScan { input, op, exclusive, identity } => {
                let in_ty = declaration(*input)?.elem_ty.clone();
                if &in_ty != output_type {
                    return Err(InvalidBoundary);
                }
                let init_val = buffer_val_to_vm(identity);
                if !flat_value(&init_val, output_type) {
                    return Err(InvalidBoundary);
                }
                validate_scan_op(*op, output_type)?;
                let n = lookup(*input)?.values.len();
                if !validate_shape_len(&stage.shape, n) || !validate_shape_len(&out_decl.shape, n) {
                    return Err(InvalidInput);
                }
                let bytes = 2usize
                    .checked_mul(n)
                    .and_then(|c| c.checked_add(1))
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .ok_or(RecoveryError::Allocation)?;
                let sh = match stage.shape {
                    BufferShape::Dynamic1D { .. } => BufferShape::Dense1D(n as u64),
                    _ => stage.shape.clone(),
                };
                StagePlan {
                    sources: vec![*input],
                    param_tys: vec![in_ty],
                    kind: StageKind::PrefixScan {
                        op: *op,
                        exclusive: *exclusive,
                        overflow: stage.numeric.overflow,
                        acc: init_val,
                    },
                    len: n,
                    out_binding_len: n,
                    bytes,
                    staged_cap: n,
                    staged_init: None,
                    shape: sh,
                }
            }
            GraphOp::Reduce { input, op, identity } => {
                let in_ty = declaration(*input)?.elem_ty.clone();
                if &in_ty != output_type {
                    return Err(InvalidBoundary);
                }
                let init_val = buffer_val_to_vm(identity);
                if !flat_value(&init_val, output_type) {
                    return Err(InvalidBoundary);
                }
                validate_scan_op(*op, output_type)?;
                let n = lookup(*input)?.values.len();
                if !validate_shape_len(&stage.shape, n)
                    || !matches!(out_decl.shape, BufferShape::Scalar | BufferShape::Dense1D(1))
                {
                    return Err(InvalidInput);
                }
                let bytes = n
                    .checked_add(1)
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .ok_or(RecoveryError::Allocation)?;
                StagePlan {
                    sources: vec![*input],
                    param_tys: vec![in_ty],
                    kind: StageKind::Reduce {
                        op: *op,
                        overflow: stage.numeric.overflow,
                        acc: init_val,
                    },
                    len: n,
                    out_binding_len: 1,
                    bytes,
                    staged_cap: 0,
                    staged_init: Some(Vec::new()),
                    shape: BufferShape::Scalar,
                }
            }
            GraphOp::Scatter { values, indices, target_len, conflict, identity } => {
                let val_ty = declaration(*values)?.elem_ty.clone();
                let idx_ty = declaration(*indices)?.elem_ty.clone();
                if &val_ty != output_type
                    || !matches!(idx_ty, Type::U32 | Type::U64 | Type::I32 | Type::I64)
                {
                    return Err(InvalidBoundary);
                }
                let tlen = usize::try_from(*target_len).map_err(|_| RecoveryError::Allocation)?;
                let has_identity = identity.is_some();
                let init_val = match identity {
                    Some(v) => {
                        let vm_v = buffer_val_to_vm(v);
                        if !flat_value(&vm_v, output_type) {
                            return Err(InvalidBoundary);
                        }
                        vm_v
                    }
                    None => Value::Unit,
                };
                let n = lookup(*values)?.values.len();
                if lookup(*indices)?.values.len() != n
                    || !validate_shape_len(&out_decl.shape, tlen)
                {
                    return Err(InvalidInput);
                }
                let bytes = 2usize
                    .checked_mul(n)
                    .and_then(|c| c.checked_add(tlen))
                    .and_then(|c| c.checked_mul(size_of::<Value>()))
                    .and_then(|c| c.checked_add(tlen.checked_mul(size_of::<bool>())?))
                    .ok_or(RecoveryError::Allocation)?;
                let mut init_buf = Vec::new();
                init_buf.try_reserve_exact(tlen).map_err(|_| RecoveryError::Allocation)?;
                init_buf.resize(tlen, init_val);
                let mut written = Vec::new();
                written.try_reserve_exact(tlen).map_err(|_| RecoveryError::Allocation)?;
                written.resize(tlen, false);
                StagePlan {
                    sources: vec![*values, *indices],
                    param_tys: vec![val_ty, idx_ty],
                    kind: StageKind::Scatter {
                        target_len: tlen,
                        conflict: *conflict,
                        overflow: stage.numeric.overflow,
                        has_identity,
                        written,
                    },
                    len: n,
                    out_binding_len: tlen,
                    bytes,
                    staged_cap: tlen,
                    staged_init: Some(init_buf),
                    shape: BufferShape::Dense1D(*target_len),
                }
            }
            _ => return Err(InvalidBoundary),
        };

        if bytes > policy.max_checkpoint_bytes {
            return Err(RecoveryError::Budget {
                needed: bytes,
                limit: policy.max_checkpoint_bytes,
            });
        }

        let mut inputs = Vec::with_capacity(sources.len());
        for (&h, pty) in sources.iter().zip(&param_tys) {
            let data = lookup(h)?;
            let decl = declaration(h)?;
            if *pty != decl.elem_ty
                || !stage.inputs.iter().any(|edge| edge.buffer == h)
                || data.values.len() != len
                || !data.shape.compatible_with(&decl.shape)
                || !validate_shape_len(&data.shape, len)
                || !validate_shape_len(&decl.shape, len)
                || !data.values.iter().all(|v| flat_value(v, &decl.elem_ty))
            {
                return Err(InvalidInput);
            }
            inputs.push(data.values.as_slice());
        }

        // Account for every materialized binding (including the output) before
        // pinning or choosing a fallback. Dispatch tiling does not shrink a binding.
        let mut largest = 0u64;
        for (handle, blen) in sources
            .iter()
            .copied()
            .map(|h| (h, len))
            .chain([(out_handle, out_binding_len)])
        {
            let decl = declaration(handle)?;
            let rule = decl.layout.to_storage_layout_kind().rule();
            let (size, align) = type_size_align(mir, &decl.elem_ty, rule)
                .or_else(|| type_size_align(mir, &decl.elem_ty, LayoutRule::Abi))
                .ok_or(InvalidInput)?;
            let align = if rule == LayoutRule::Std140 {
                align.max(16)
            } else {
                align
            };
            let stride = u64::from(size.max(1)).next_multiple_of(u64::from(align));
            let required = stride.checked_mul(blen as u64).ok_or(InvalidInput)?;
            if decl
                .byte_capacity
                .is_some_and(|capacity| required > capacity)
            {
                return Err(InvalidInput);
            }
            largest = largest.max(required);
        }
        let devices = candidates
            .iter()
            .take(if policy.pinned { 1 } else { candidates.len() })
            .filter(|dev| {
                dev.max_dispatch_elements != 0
                    && dev.max_buffer_bytes >= largest
                    && select_device(graph, mir, std::slice::from_ref(*dev)).is_ok()
            })
            .collect::<Vec<_>>();
        if devices.is_empty() {
            return Err(RecoveryError::NoDevice);
        }
        let staged = match staged_init {
            Some(buf) => buf,
            None => {
                let mut buf = Vec::new();
                buf.try_reserve_exact(staged_cap)
                    .map_err(|_| RecoveryError::Allocation)?;
                buf
            }
        };
        Ok(Self {
            mir,
            node,
            kind,
            inputs,
            output_type,
            shape,
            len,
            cursor: 0,
            tile_cap,
            pinned: policy.pinned,
            devices,
            route: 0,
            generation: Generation(Arc::new(())),
            pending: None,
            staged: Some(staged),
        })
    }

    pub fn generation(&self) -> Generation {
        self.generation.clone()
    }

    pub fn device(&self) -> &DeviceCapabilities {
        self.devices[self.route]
    }

    pub fn saved(&self) -> usize {
        if self.staged.is_some() { self.cursor } else { 0 }
    }

    /// Running accumulator for `PrefixScan` or `Reduce` stages at the current checkpoint cursor.
    pub fn accumulator(&self) -> Option<&Value> {
        match &self.kind {
            StageKind::PrefixScan { acc, .. } | StageKind::Reduce { acc, .. } => Some(acc),
            _ => None,
        }
    }

    fn current(&self, generation: &Generation) -> bool {
        self.staged.is_some() && Arc::ptr_eq(&self.generation.0, &generation.0)
    }

    fn matches(&self, tile: &Tile) -> bool {
        self.current(&tile.generation) && self.pending.as_ref() == Some(&tile.range)
    }

    fn fail<T>(&mut self, error: RecoveryError) -> Result<T, RecoveryError> {
        self.staged = None;
        self.pending = None;
        Err(error)
    }

    /// Only a contiguous prefix can be saved. At most one range is in flight.
    pub fn issue(&mut self) -> Result<Option<Tile>, RecoveryError> {
        if self.staged.is_none() {
            return Err(RecoveryError::Closed);
        }
        if self.pending.is_some() {
            return Err(RecoveryError::Busy);
        }
        if self.cursor == self.len {
            return Ok(None);
        }
        let limit = usize::try_from(self.device().max_dispatch_elements).unwrap_or(usize::MAX);
        let end = self.cursor + (self.len - self.cursor).min(self.tile_cap).min(limit);
        self.pending = Some(self.cursor..end);
        Ok(Some(Tile {
            generation: self.generation(),
            range: self.cursor..end,
        }))
    }

    /// Only active work can read a checkpoint, in kernel argument order.
    pub fn columns(&self, tile: &Tile) -> Option<impl Iterator<Item = &[Value]>> {
        let range = tile.range();
        self.matches(tile)
            .then(|| self.inputs.iter().map(move |data| &data[range.clone()]))
    }

    pub fn uniforms(&self) -> &[BufferValue] {
        match &self.kind {
            StageKind::MapZip { uniforms, .. } | StageKind::Filter { uniforms, .. } => uniforms,
            StageKind::PrefixScan { .. } | StageKind::Reduce { .. } | StageKind::Scatter { .. } => &[],
        }
    }

    pub fn kernel(&self) -> FuncId {
        match &self.kind {
            StageKind::MapZip { kernel, .. } => *kernel,
            StageKind::Filter { predicate, .. } => *predicate,
            StageKind::PrefixScan { op: ScanReduceOp::Custom(fid), .. }
            | StageKind::Reduce { op: ScanReduceOp::Custom(fid), .. } => *fid,
            _ => FuncId(0),
        }
    }

    /// Validate an entire readback before moving the saved cursor.
    ///
    /// Expected `values` shape per stage:
    /// - `Map`/`Zip`: one output element per index in `tile.range()`.
    /// - `Filter`: one `Value::Bool` keep flag per index in `tile.range()`.
    /// - `PrefixScan`: one scanned output element per index in `tile.range()`.
    /// - `Reduce`: a single-element slice holding the updated running accumulator.
    /// - `Scatter`: one element value per index in `tile.range()` (paired with checkpointed indices).
    pub fn complete(&mut self, tile: &Tile, values: &[Value]) -> Result<Event, RecoveryError> {
        if !self.matches(tile) {
            return Ok(Event::Stale);
        }
        let range = tile.range();
        match &mut self.kind {
            StageKind::MapZip { .. } => {
                if values.len() != range.len()
                    || !values.iter().all(|v| flat_value(v, self.output_type))
                {
                    return self.fail(RecoveryError::InvalidCompletion);
                }
                self.staged
                    .as_mut()
                    .ok_or(RecoveryError::Closed)?
                    .extend_from_slice(values);
                self.cursor += range.len();
            }
            StageKind::Filter { keep, .. } => {
                if values.len() != range.len()
                    || !values.iter().all(|v| matches!(v, Value::Bool(_)))
                {
                    return self.fail(RecoveryError::InvalidCompletion);
                }
                let src = self.inputs[0];
                let staged = self.staged.as_mut().ok_or(RecoveryError::Closed)?;
                for (offset, flag) in values.iter().enumerate() {
                    let Value::Bool(b) = *flag else { unreachable!() };
                    keep.push(b);
                    if b {
                        staged.push(src[range.start + offset].clone());
                    }
                }
                self.cursor += range.len();
            }
            StageKind::PrefixScan { op, exclusive, overflow, acc } => {
                if values.len() != range.len()
                    || !values.iter().all(|v| flat_value(v, self.output_type))
                {
                    return self.fail(RecoveryError::InvalidCompletion);
                }
                if !values.is_empty() {
                    let next_acc = if *exclusive {
                        if values[0] != *acc {
                            return self.fail(RecoveryError::InvalidCompletion);
                        }
                        let mut vm = Vm::new(self.mir);
                        match apply_scan_op(
                            &mut vm,
                            *op,
                            *overflow,
                            values[values.len() - 1].clone(),
                            self.inputs[0][range.end - 1].clone(),
                            self.node,
                            range.end - 1,
                        ) {
                            Ok(v) if flat_value(&v, self.output_type) => v,
                            Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                            Err(err) => return self.fail(RecoveryError::Execution(err)),
                        }
                    } else {
                        values[values.len() - 1].clone()
                    };
                    self.staged
                        .as_mut()
                        .ok_or(RecoveryError::Closed)?
                        .extend_from_slice(values);
                    *acc = next_acc;
                }
                self.cursor += range.len();
            }
            StageKind::Reduce { acc, .. } => {
                if values.len() != 1 || !flat_value(&values[0], self.output_type) {
                    return self.fail(RecoveryError::InvalidCompletion);
                }
                *acc = values[0].clone();
                self.cursor += range.len();
            }
            StageKind::Scatter { target_len, conflict, overflow, has_identity, written } => {
                if values.len() != range.len()
                    || !values.iter().all(|v| flat_value(v, self.output_type))
                {
                    return self.fail(RecoveryError::InvalidCompletion);
                }
                let idx_col = self.inputs[1];
                let staged = self.staged.as_ref().ok_or(RecoveryError::Closed)?;
                let mut next_out = staged.clone();
                let mut next_written = written.clone();
                let mut vm = Vm::new(self.mir);
                for (offset, val) in values.iter().enumerate() {
                    let elem = range.start + offset;
                    if let Err(err) = apply_scatter_entry(
                        &mut vm,
                        self.node,
                        elem,
                        val.clone(),
                        &idx_col[elem],
                        *target_len,
                        *conflict,
                        *overflow,
                        *has_identity,
                        &mut next_out,
                        &mut next_written,
                    ) {
                        return self.fail(RecoveryError::Execution(err));
                    }
                }
                *self.staged.as_mut().ok_or(RecoveryError::Closed)? = next_out;
                *written = next_written;
                self.cursor += range.len();
            }
        }
        self.pending = None;
        Ok(Event::Saved)
    }

    /// Never turn a shader, numeric or memory error into a device-loss retry.
    pub fn failed(&mut self, tile: &Tile, error: GpuError) -> Result<Event, RecoveryError> {
        if !self.matches(tile) {
            return Ok(Event::Stale);
        }
        match error.kind {
            GpuErrorKind::DeviceLost | GpuErrorKind::AbandonedGeneration => {
                self.device_lost(&tile.generation)
            }
            kind => self.fail(RecoveryError::Device(kind, error.message)),
        }
    }

    /// Invalidate callbacks before selecting another legal device. Once the
    /// last readback is private on the host no additional device is needed.
    pub fn device_lost(&mut self, generation: &Generation) -> Result<Event, RecoveryError> {
        if !self.current(generation) {
            return Ok(Event::Stale);
        }
        if self.pinned {
            return self.fail(RecoveryError::PinnedLoss);
        }
        self.pending = None;
        self.generation = Generation(Arc::new(()));
        if self.saved() != self.len {
            if self.route + 1 == self.devices.len() {
                return self.fail(RecoveryError::NoDevice);
            }
            self.route += 1;
        }
        Ok(Event::Recovered)
    }

    /// Resume only when the scalar VM was explicitly admitted as a legal route.
    /// All trap locations retain their original global element index.
    pub fn finish_scalar(&mut self) -> Result<(), RecoveryError> {
        if self.staged.is_none() {
            return Err(RecoveryError::Closed);
        }
        if self.saved() == self.len {
            return Ok(());
        }
        if self.device().kind != DeviceKind::Scalar {
            return Err(RecoveryError::NotScalar);
        }
        let mut vm = Vm::new(self.mir);
        while let Some(tile) = self.issue()? {
            for index in tile.range() {
                match &mut self.kind {
                    StageKind::MapZip { kernel, uniforms } => {
                        let args = self
                            .inputs
                            .iter()
                            .map(|data| data[index].clone())
                            .chain(uniforms.iter().map(buffer_val_to_vm))
                            .collect();
                        match call_vm(&mut vm, *kernel, args, self.node, index) {
                            Ok(value) if flat_value(&value, self.output_type) => {
                                self.staged
                                    .as_mut()
                                    .ok_or(RecoveryError::Closed)?
                                    .push(value);
                                self.cursor += 1;
                            }
                            Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                            Err(error) => return self.fail(RecoveryError::Execution(error)),
                        }
                    }
                    StageKind::Filter { predicate, uniforms, keep } => {
                        let mut args = Vec::with_capacity(1 + uniforms.len());
                        args.push(self.inputs[0][index].clone());
                        args.extend(uniforms.iter().map(buffer_val_to_vm));
                        match call_vm(&mut vm, *predicate, args, self.node, index) {
                            Ok(Value::Bool(b)) => {
                                keep.push(b);
                                if b {
                                    self.staged
                                        .as_mut()
                                        .ok_or(RecoveryError::Closed)?
                                        .push(self.inputs[0][index].clone());
                                }
                                self.cursor += 1;
                            }
                            Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                            Err(error) => return self.fail(RecoveryError::Execution(error)),
                        }
                    }
                    StageKind::PrefixScan { op, exclusive, overflow, acc } => {
                        let elem = self.inputs[0][index].clone();
                        if *exclusive {
                            self.staged
                                .as_mut()
                                .ok_or(RecoveryError::Closed)?
                                .push(acc.clone());
                            match apply_scan_op(&mut vm, *op, *overflow, acc.clone(), elem, self.node, index) {
                                Ok(next) if flat_value(&next, self.output_type) => *acc = next,
                                Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                                Err(error) => return self.fail(RecoveryError::Execution(error)),
                            }
                        } else {
                            match apply_scan_op(&mut vm, *op, *overflow, acc.clone(), elem, self.node, index) {
                                Ok(next) if flat_value(&next, self.output_type) => {
                                    self.staged
                                        .as_mut()
                                        .ok_or(RecoveryError::Closed)?
                                        .push(next.clone());
                                    *acc = next;
                                }
                                Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                                Err(error) => return self.fail(RecoveryError::Execution(error)),
                            }
                        }
                        self.cursor += 1;
                    }
                    StageKind::Reduce { op, overflow, acc } => {
                        let elem = self.inputs[0][index].clone();
                        match apply_scan_op(&mut vm, *op, *overflow, acc.clone(), elem, self.node, index) {
                            Ok(next) if flat_value(&next, self.output_type) => {
                                *acc = next;
                                self.cursor += 1;
                            }
                            Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                            Err(error) => return self.fail(RecoveryError::Execution(error)),
                        }
                    }
                    StageKind::Scatter { target_len, conflict, overflow, has_identity, written } => {
                        let staged = self.staged.as_mut().ok_or(RecoveryError::Closed)?;
                        if let Err(err) = apply_scatter_entry(
                            &mut vm,
                            self.node,
                            index,
                            self.inputs[0][index].clone(),
                            &self.inputs[1][index],
                            *target_len,
                            *conflict,
                            *overflow,
                            *has_identity,
                            staged,
                            written,
                        ) {
                            return self.fail(RecoveryError::Execution(err));
                        }
                        self.cursor += 1;
                    }
                }
            }
            self.pending = None;
        }
        Ok(())
    }

    /// Move the complete output into the caller exactly once. Host effects
    /// must follow this transfer and never be issued from a tile callback.
    pub fn publish(&mut self) -> Result<GraphBufferData, RecoveryError> {
        let staged = self.staged.as_ref().ok_or(RecoveryError::Closed)?;
        if self.cursor != self.len || self.pending.is_some() {
            return Err(RecoveryError::Incomplete);
        }
        let shape = match &self.kind {
            StageKind::Filter { .. } => BufferShape::Dense1D(staged.len() as u64),
            StageKind::Reduce { .. } => BufferShape::Scalar,
            _ => self.shape.clone(),
        };
        let values = match &self.kind {
            StageKind::Reduce { acc, .. } => {
                let _ = self.staged.take().ok_or(RecoveryError::Closed)?;
                vec![acc.clone()]
            }
            _ => self.staged.take().ok_or(RecoveryError::Closed)?,
        };
        Ok(GraphBufferData { shape, values })
    }
}
