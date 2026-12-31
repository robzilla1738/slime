//! Recover a checked graph stage at a pure element boundary.
//!
//! The caller owns immutable inputs for the lifetime of the checkpoint.
//! Submit only the ranges issued by this stage, to private output buffers.
//! Return readbacks through `complete` and device-loss notifications through
//! `device_lost` on the owning thread. Neither operation publishes effects.
//! Only the unique successful `publish` transfers the result to a consumer.
//! Stateful operators (including scans, scatter and draws) must stay outside
//! the replay boundary: reissuing an independent range would change semantics.

use crate::compute_graph::{buffer_val_to_vm, call_vm, GraphBufferData, GraphExecError};
use crate::{Value, Vm};
use slime_gpu::{GpuError, GpuErrorKind};
use slime_mir::graph::{
    select_device, validate_compute_graph, BufferHandle, BufferShape, BufferValue, ComputeGraph,
    DeviceCapabilities, DeviceKind, GraphOp, NodeId, PurityContract,
};
use slime_mir::{layout::type_size_align, types::LayoutRule, FuncId, Module, Type};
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

pub struct Checkpoint<'a> {
    mir: &'a Module,
    node: NodeId,
    kernel: FuncId,
    inputs: Vec<&'a [Value]>,
    uniforms: &'a [BufferValue],
    output_type: &'a Type,
    shape: BufferShape,
    len: usize,
    tile_cap: usize,
    pinned: bool,
    devices: Vec<&'a DeviceCapabilities>,
    route: usize,
    generation: Generation,
    pending: Option<Range<usize>>,
    staged: Option<Vec<Value>>,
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
        let (kernel, sources, uniforms) = match &stage.op {
            GraphOp::Map {
                kernel,
                input,
                uniforms,
            } => (*kernel, std::slice::from_ref(input), uniforms),
            GraphOp::Zip {
                kernel,
                inputs,
                uniforms,
            } => (*kernel, inputs.as_slice(), uniforms),
            _ => return Err(InvalidBoundary),
        };
        let tile_cap = policy.tile_elements.min(
            usize::try_from(graph.max_chunk_elements.unwrap_or(u64::MAX)).unwrap_or(usize::MAX),
        );
        if tile_cap == 0 || sources.is_empty() {
            return Err(InvalidBoundary);
        }
        let declaration = |h: BufferHandle| graph.buffers.get(h.id.index()).ok_or(InvalidBoundary);
        let output_type = &declaration(stage.outputs[0].buffer)?.elem_ty;
        let function = mir.functions.get(kernel.index()).ok_or(InvalidBoundary)?;
        let params = function
            .locals
            .get(..function.param_count)
            .ok_or(InvalidBoundary)?;
        if &function.ret_ty != output_type
            || params.len() != sources.len() + uniforms.len()
            || uniforms
                .iter()
                .zip(&params[sources.len()..])
                .any(|(value, param)| !flat_value(&buffer_val_to_vm(value), &param.ty))
            || !matches!(
                output_type,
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
        {
            return Err(InvalidBoundary);
        }
        let lookup = |h: BufferHandle| {
            buffers
                .get(&h)
                .ok_or(RecoveryError::Execution(GraphExecError::MissingInput(h)))
        };
        let len = lookup(sources[0])?.values.len();
        let valid_len = |shape: &BufferShape| match shape {
            BufferShape::Dynamic1D { max_len } => max_len.is_none_or(|n| len as u64 <= n),
            _ => shape.element_count() == Some(len as u64),
        };
        if !valid_len(&stage.shape) || !valid_len(&declaration(stage.outputs[0].buffer)?.shape) {
            return Err(InvalidInput);
        }
        let bytes = sources
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(len))
            .and_then(|n| n.checked_mul(size_of::<Value>()))
            .and_then(|n| n.checked_add(std::mem::size_of_val(uniforms.as_slice())))
            .ok_or(RecoveryError::Allocation)?;
        if bytes > policy.max_checkpoint_bytes {
            return Err(RecoveryError::Budget {
                needed: bytes,
                limit: policy.max_checkpoint_bytes,
            });
        }
        let mut inputs = Vec::new();
        for (&h, param) in sources.iter().zip(params) {
            let data = lookup(h)?;
            let decl = declaration(h)?;
            if param.ty != decl.elem_ty
                || !stage.inputs.iter().any(|edge| edge.buffer == h)
                || data.values.len() != len
                || !data.shape.compatible_with(&decl.shape)
                || !valid_len(&data.shape)
                || !valid_len(&decl.shape)
                || !data.values.iter().all(|v| flat_value(v, &decl.elem_ty))
            {
                return Err(InvalidInput);
            }
            inputs.push(data.values.as_slice());
        }
        // The graph-wide selector only knows static extents. Account for
        // every materialized binding (including the output) before pinning
        // or choosing a fallback. Dispatch tiling does not shrink a binding.
        let mut largest = 0;
        for handle in sources.iter().copied().chain([stage.outputs[0].buffer]) {
            let decl = declaration(handle)?;
            let rule = decl.layout.to_storage_layout_kind().rule();
            // Scalar-only types such as i64 have no portable shader layout.
            // Preserve the CPU route and charge their actual native width.
            let (size, align) = type_size_align(mir, &decl.elem_ty, rule)
                .or_else(|| type_size_align(mir, &decl.elem_ty, LayoutRule::Abi))
                .ok_or(InvalidInput)?;
            let align = if rule == LayoutRule::Std140 {
                align.max(16)
            } else {
                align
            };
            let stride = u64::from(size.max(1)).next_multiple_of(u64::from(align));
            let required = stride.checked_mul(len as u64).ok_or(InvalidInput)?;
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
        let mut staged = Vec::new();
        staged
            .try_reserve_exact(len)
            .map_err(|_| RecoveryError::Allocation)?;
        let shape = match stage.shape {
            BufferShape::Dynamic1D { .. } => BufferShape::Dense1D(len as u64),
            _ => stage.shape.clone(),
        };
        Ok(Self {
            mir,
            node,
            kernel,
            inputs,
            uniforms,
            output_type,
            shape,
            len,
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
        self.staged.as_ref().map_or(0, Vec::len)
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
        let start = self.staged.as_ref().ok_or(RecoveryError::Closed)?.len();
        if self.pending.is_some() {
            return Err(RecoveryError::Busy);
        }
        if start == self.len {
            return Ok(None);
        }
        let limit = usize::try_from(self.device().max_dispatch_elements).unwrap_or(usize::MAX);
        let end = start + (self.len - start).min(self.tile_cap).min(limit);
        self.pending = Some(start..end);
        Ok(Some(Tile {
            generation: self.generation(),
            range: start..end,
        }))
    }

    /// Only active work can read a checkpoint, in kernel argument order.
    pub fn columns(&self, tile: &Tile) -> Option<impl Iterator<Item = &[Value]>> {
        let range = tile.range();
        self.matches(tile)
            .then(|| self.inputs.iter().map(move |data| &data[range.clone()]))
    }

    pub fn uniforms(&self) -> &[BufferValue] {
        self.uniforms
    }

    pub fn kernel(&self) -> FuncId {
        self.kernel
    }

    /// Validate an entire readback before moving the saved cursor.
    pub fn complete(&mut self, tile: &Tile, values: &[Value]) -> Result<Event, RecoveryError> {
        if !self.matches(tile) {
            return Ok(Event::Stale);
        }
        if values.len() != tile.range.len()
            || !values.iter().all(|v| flat_value(v, self.output_type))
        {
            return self.fail(RecoveryError::InvalidCompletion);
        }
        self.staged
            .as_mut()
            .ok_or(RecoveryError::Closed)?
            .extend_from_slice(values);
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
                let args = self
                    .inputs
                    .iter()
                    .map(|data| data[index].clone())
                    .chain(self.uniforms.iter().map(buffer_val_to_vm))
                    .collect();
                match call_vm(&mut vm, self.kernel, args, self.node, index) {
                    Ok(value) if flat_value(&value, self.output_type) => self
                        .staged
                        .as_mut()
                        .ok_or(RecoveryError::Closed)?
                        .push(value),
                    Ok(_) => return self.fail(RecoveryError::InvalidCompletion),
                    Err(error) => return self.fail(RecoveryError::Execution(error)),
                }
            }
            self.pending = None;
        }
        Ok(())
    }

    /// Move the complete output into the caller exactly once. Host effects
    /// must follow this transfer and never be issued from a tile callback.
    pub fn publish(&mut self) -> Result<GraphBufferData, RecoveryError> {
        let values = self.staged.as_ref().ok_or(RecoveryError::Closed)?;
        if values.len() != self.len || self.pending.is_some() {
            return Err(RecoveryError::Incomplete);
        }
        Ok(GraphBufferData {
            shape: self.shape.clone(),
            values: self.staged.take().ok_or(RecoveryError::Closed)?,
        })
    }
}
