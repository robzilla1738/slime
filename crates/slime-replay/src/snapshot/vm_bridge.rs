//! Lossless conversion between a live `slime_vm::Vm` and a portable `SLMSNP01` snapshot.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use slime_mir::{BlockId, EnumId, FuncId, LocalId, Module, Place, Projection, Span, StructId, TrapCode, VtableId};
use slime_vm::{
    ColumnData, ColumnsInstance, HandleValue, ParkedWaitKind, RefStep, RefTarget, SlotEntry,
    TableInstance, Value, Vm, VmChanSnapshot, VmCompactColdSnapshot, VmCompactFrameSnapshot,
    VmCompactRefSnapshot, VmExecSnapshot, VmFrameSnapshot, VmLockGuardSnapshot, VmLockSnapshot,
    VmNetWaitArgsSnapshot, VmPendingStartSnapshot, VmSchedScopeSnapshot, VmSchedulerSnapshot,
    VmSlotArgsSnapshot, VmSocketArgsSnapshot, VmTaskScopeSnapshot, VmTaskSnapshot,
    VmWaitOutcomeSnapshot, VmWaitPayloadSnapshot, VmWaitStateSnapshot,
};

use crate::snapshot::codec::{decode_snapshot_bin, encode_snapshot_bin};
use crate::snapshot::heap::HeapSnapshot;
use crate::snapshot::state::{
    AtomicSnapshot, ExternalEffectRequest, PortableChan, PortableColumn, PortableColumns,
    PortableCompactCold, PortableCompactFrame, PortableCompactRef, PortableFrame, PortableLock,
    PortableLockGuard, PortableNetWaitArgs, PortablePendingStart, PortablePlace,
    PortableProjection, PortableRefStep, PortableRefTarget, PortableSchedScope, PortableScheduler,
    PortableSlotArgs, PortableSlotEntry, PortableSocketArgs, PortableTable, PortableTask,
    PortableTaskScope, PortableValue, PortableWaitOutcome, PortableWaitPayload,
    PortableWaitState, ProgramSnapshot, RuntimeCounters,
};
use crate::snapshot::{SnapshotError, SnapshotHeader};

/// Captures a live paused `Vm` into a portable [`ProgramSnapshot`].
pub fn snapshot_vm(
    vm: &Vm<'_>,
    header: SnapshotHeader,
    resume_active: bool,
    quantum_end: u64,
    effects: Vec<ExternalEffectRequest>,
) -> Result<ProgramSnapshot, SnapshotError> {
    let exec = vm
        .capture_exec_snapshot(resume_active, quantum_end)
        .map_err(SnapshotError::PortabilityViolation)?;
    let counters = RuntimeCounters {
        tick: exec.tick,
        steps: exec.steps,
        virtual_now_ns: exec.virtual_now_ns,
        alloc_count: exec.alloc_count,
        alloc_bytes: exec.alloc_bytes,
        buffer_copies: exec.buffer_copies,
        free_count: exec.free_count,
        drop_count: exec.drop_count,
        max_memory_bytes: exec.max_memory_bytes,
        reserved_bytes: exec.reserved_bytes,
        next_heap_id: exec.next_heap_id,
        next_temp_id: exec.next_temp_id,
        next_shared_id: exec.next_shared_id,
        next_arena_id: exec.next_arena_id,
        next_fat_ref_id: exec.next_fat_ref_id,
        next_sync_id: exec.next_sync_id,
        task_id: exec.task_id,
        last_task_id: exec.last_task_id,
    };
    let mut atomics = BTreeMap::new();
    for (k, v) in exec.atomic_u64s {
        atomics.insert(k, AtomicSnapshot::U64(v));
    }
    for (k, v) in exec.atomic_bools {
        if atomics.contains_key(&k) {
            return Err(SnapshotError::InvalidData(format!(
                "atomic id {k} collides between u64 and bool"
            )));
        }
        atomics.insert(k, AtomicSnapshot::Bool(v));
    }
    let snap = ProgramSnapshot {
        header,
        counters,
        heap: HeapSnapshot::empty(),
        tables: Vec::new(),
        globals: exec.globals.iter().map(val_to_p).collect(),
        frames: exec.frames.iter().map(frame_to_p).collect(),
        temp_cells: exec.temp_cells.iter().map(|(&k, v)| (k, val_to_p(v))).collect(),
        heap_cells: exec.heap_cells.iter().map(|(&k, v)| (k, val_to_p(v))).collect(),
        shared_cells: exec
            .shared_cells
            .iter()
            .map(|(&k, (a, b, v))| (k, (*a, *b, v.as_ref().map(val_to_p))))
            .collect(),
        borrowed_fat_refs: exec
            .borrowed_fat_refs
            .iter()
            .map(|(&k, rt)| (k, ref_to_p(rt)))
            .collect(),
        fat_cell_vtables: exec.fat_cell_vtables.iter().map(|(&k, v)| (k, v.0)).collect(),
        atomics,
        chans: exec
            .chans
            .iter()
            .map(|(&k, c)| {
                (
                    k,
                    PortableChan {
                        cap: c.cap as u64,
                        closed: c.closed,
                        buf: c.buf.iter().map(val_to_p).collect(),
                        recv_waiters: c.recv_waiters.clone(),
                        send_waiters: c.send_waiters.iter().map(|(t, v)| (*t, val_to_p(v))).collect(),
                    },
                )
            })
            .collect(),
        typed_handles: super::PortableHandles {
            last_key: exec.handles.last_key,
            slots: exec.handles.slots.iter().map(|(&key, entry)| {
                (key, (entry.tag, entry.value.as_ref().map(val_to_p)))
            }).collect(),
        },
        locks: exec
            .locks
            .iter()
            .map(|(&k, l)| {
                (
                    k,
                    PortableLock {
                        locked: l.locked,
                        owner: l.owner,
                        value: val_to_p(&l.value),
                        waiters: l.waiters.clone(),
                    },
                )
            })
            .collect(),
        task_scopes: exec
            .task_scopes
            .iter()
            .map(|(&k, sc)| {
                (
                    k,
                    PortableTaskScope {
                        limit: sc.limit.map(|n| n as u64),
                        running_limit: sc.running_limit.map(|n| n as u64),
                        failed: sc.failed,
                    },
                )
            })
            .collect(),
        scheduler: exec
            .scheduler
            .as_ref()
            .map(|s| sched_to_p(s, exec.resume_active, exec.quantum_end)),
        gpu_buffers: Vec::new(),
        effects,
        stdout: exec.stdout,
    };
    snap.validate()?;
    Ok(snap)
}

/// Restores a live `Vm` and resume cursor `(resume_active, quantum_end)` from a [`ProgramSnapshot`].
pub fn restore_vm<'m>(
    module: &'m Module,
    snap: &ProgramSnapshot,
) -> Result<(Vm<'m>, bool, u64), SnapshotError> {
    snap.validate()?;
    let mut atomic_u64s = BTreeMap::new();
    let mut atomic_bools = BTreeMap::new();
    for (&k, a) in &snap.atomics {
        match *a {
            AtomicSnapshot::U64(n) => {
                atomic_u64s.insert(k, n);
            }
            AtomicSnapshot::Bool(b) => {
                atomic_bools.insert(k, b);
            }
        }
    }
    let (resume_active, quantum_end) = snap
        .scheduler
        .as_ref()
        .map_or((false, 0), |s| (s.resume_active, s.quantum_end));
    let exec = VmExecSnapshot {
        globals: snap.globals.iter().map(p_to_val).collect::<Result<_, _>>()?,
        tick: snap.counters.tick,
        steps: snap.counters.steps,
        alloc_count: snap.counters.alloc_count,
        alloc_bytes: snap.counters.alloc_bytes,
        buffer_copies: snap.counters.buffer_copies,
        free_count: snap.counters.free_count,
        drop_count: snap.counters.drop_count,
        max_memory_bytes: snap.counters.max_memory_bytes,
        reserved_bytes: snap.counters.reserved_bytes,
        frames: snap.frames.iter().map(p_to_frame).collect::<Result<_, _>>()?,
        temp_cells: snap
            .temp_cells
            .iter()
            .map(|(&k, v)| Ok((k, p_to_val(v)?)))
            .collect::<Result<_, SnapshotError>>()?,
        next_temp_id: snap.counters.next_temp_id,
        heap_cells: snap
            .heap_cells
            .iter()
            .map(|(&k, v)| Ok((k, p_to_val(v)?)))
            .collect::<Result<_, SnapshotError>>()?,
        next_heap_id: snap.counters.next_heap_id,
        next_arena_id: snap.counters.next_arena_id,
        shared_cells: snap
            .shared_cells
            .iter()
            .map(|(&k, (a, b, v))| Ok((k, (*a, *b, v.as_ref().map(p_to_val).transpose()?))))
            .collect::<Result<_, SnapshotError>>()?,
        next_shared_id: snap.counters.next_shared_id,
        borrowed_fat_refs: snap
            .borrowed_fat_refs
            .iter()
            .map(|(&k, rt)| Ok((k, p_to_ref(rt)?)))
            .collect::<Result<_, SnapshotError>>()?,
        next_fat_ref_id: snap.counters.next_fat_ref_id,
        fat_cell_vtables: snap.fat_cell_vtables.iter().map(|(&k, &v)| (k, VtableId(v))).collect(),
        atomic_u64s,
        atomic_bools,
        chans: snap
            .chans
            .iter()
            .map(|(&k, c)| {
                let send_waiters = c
                    .send_waiters
                    .iter()
                    .map(|(t, v)| Ok((*t, p_to_val(v)?)))
                    .collect::<Result<_, SnapshotError>>()?;
                Ok((
                    k,
                    VmChanSnapshot {
                        cap: usize::try_from(c.cap).map_err(|_| {
                            SnapshotError::LimitExceeded("chan cap exceeds usize".to_owned())
                        })?,
                        closed: c.closed,
                        buf: c.buf.iter().map(p_to_val).collect::<Result<_, _>>()?,
                        recv_waiters: c.recv_waiters.clone(),
                        send_waiters,
                    },
                ))
            })
            .collect::<Result<_, SnapshotError>>()?,
        handles: slime_mir::handles::Handles {
            last_key: snap.typed_handles.last_key,
            slots: snap.typed_handles.slots.iter().map(|(&key, (tag, value))| {
                Ok((key, slime_mir::handles::Slot {
                    tag: *tag,
                    value: value.as_ref().map(p_to_val).transpose()?,
                    spare: (),
                }))
            }).collect::<Result<_, SnapshotError>>()?,
        },
        locks: snap
            .locks
            .iter()
            .map(|(&k, l)| {
                Ok((
                    k,
                    VmLockSnapshot {
                        locked: l.locked,
                        owner: l.owner,
                        value: p_to_val(&l.value)?,
                        waiters: l.waiters.clone(),
                    },
                ))
            })
            .collect::<Result<_, SnapshotError>>()?,
        task_id: snap.counters.task_id,
        last_task_id: snap.counters.last_task_id,
        task_scopes: snap
            .task_scopes
            .iter()
            .map(|(&k, sc)| {
                let limit = sc
                    .limit
                    .map(usize::try_from)
                    .transpose()
                    .map_err(|_| SnapshotError::LimitExceeded(format!("task_scope {k} limit exceeds usize")))?;
                let running_limit = sc
                    .running_limit
                    .map(usize::try_from)
                    .transpose()
                    .map_err(|_| SnapshotError::LimitExceeded(format!("task_scope {k} running_limit exceeds usize")))?;
                Ok((
                    k,
                    VmTaskScopeSnapshot {
                        limit,
                        running_limit,
                        deadline_ns: None,
                        failed: sc.failed,
                    },
                ))
            })
            .collect::<Result<_, SnapshotError>>()?,
        scheduler: snap.scheduler.as_ref().map(p_to_sched).transpose()?,
        virtual_now_ns: snap.counters.virtual_now_ns,
        next_sync_id: snap.counters.next_sync_id,
        stdout: snap.stdout.clone(),
        resume_active,
        quantum_end,
    };
    let vm = Vm::restore_exec_snapshot(module, exec).map_err(SnapshotError::InvalidData)?;
    Ok((vm, resume_active, quantum_end))
}

/// Convenience helper: capture a live VM and encode straight to `SLMSNP01` bytes.
pub fn snapshot_and_encode_vm(
    vm: &Vm<'_>,
    header: SnapshotHeader,
    resume_active: bool,
    quantum_end: u64,
    effects: Vec<ExternalEffectRequest>,
) -> Result<Vec<u8>, SnapshotError> {
    let snap = snapshot_vm(vm, header, resume_active, quantum_end, effects)?;
    encode_snapshot_bin(&snap)
}

/// Convenience helper: verify/decode `SLMSNP01` bytes and restore a live VM bound to `module`.
pub fn decode_and_restore_vm<'m>(
    module: &'m Module,
    bytes: &[u8],
    expected_program_sha256: Option<[u8; 32]>,
) -> Result<(Vm<'m>, ProgramSnapshot, bool, u64), SnapshotError> {
    let snap = decode_snapshot_bin(bytes)?;
    if let Some(want) = expected_program_sha256 {
        if snap.header.program_sha256 != want {
            return Err(SnapshotError::ProgramMismatch);
        }
    }
    let (vm, ra, qe) = restore_vm(module, &snap)?;
    Ok((vm, snap, ra, qe))
}

fn p_to_vm_compact(cf: &PortableCompactFrame) -> Result<VmCompactFrameSnapshot, SnapshotError> {
    Ok(VmCompactFrameSnapshot {
        frame_count: cf.frame_count,
        bytes: cf.bytes.clone(),
        cold: match &cf.cold {
            Some(c) => Some(VmCompactColdSnapshot {
                values: c.values.iter().map(p_to_val).collect::<Result<_, _>>()?,
                places: c.places.iter().map(p_to_place).collect(),
            }),
            None => None,
        },
    })
}

/// Validates an S04 `PortableCompactFrame` without panicking.
pub(crate) fn validate_compact_frame(cf: &PortableCompactFrame) -> Result<(), SnapshotError> {
    let vm_cf = p_to_vm_compact(cf)?;
    slime_vm::validate_compact_frame_snapshot(&vm_cf).map_err(SnapshotError::InvalidData)
}

/// Rewrites inline `RefTarget::{Heap, Temp, Shared}` IDs inside an S04
/// `PortableCompactFrame` by delegating to `slime_vm::rebase_compact_frame_snapshot`.
pub(crate) fn rebase_compact_frame(
    cf: &PortableCompactFrame,
    remap: &crate::snapshot::state::IdRemap,
) -> Result<PortableCompactFrame, SnapshotError> {
    let vm_cf = p_to_vm_compact(cf)?;
    let re = slime_vm::rebase_compact_frame_snapshot(
        &vm_cf,
        &remap.heap_allocs,
        &remap.temps,
        &remap.shared,
        &remap.tables,
    )
    .map_err(SnapshotError::InvalidData)?;
    Ok(PortableCompactFrame {
        frame_count: re.frame_count,
        bytes: re.bytes,
        cold: re.cold.map(|c| PortableCompactCold {
            values: c.values.iter().map(val_to_p).collect(),
            places: c.places.iter().map(place_to_p).collect(),
        }),
    })
}

// ---- Conversions ----

fn ref_to_p(rt: &RefTarget) -> PortableRefTarget {
    let ms = |s: &[RefStep]| {
        s.iter()
            .map(|st| match *st {
                RefStep::Field(f) => PortableRefStep::Field(f),
                RefStep::Index(i) => PortableRefStep::Index(i as u64),
                RefStep::Downcast(d) => PortableRefStep::Downcast(d),
            })
            .collect()
    };
    match rt {
        RefTarget::StaticBytes { bytes, steps } => PortableRefTarget::StaticBytes {
            bytes: bytes.to_vec(),
            steps: ms(steps),
        },
        RefTarget::Local {
            frame,
            local,
            steps,
        } => PortableRefTarget::Local {
            frame: *frame as u64,
            local: *local,
            steps: ms(steps),
        },
        RefTarget::TableRow {
            owner,
            slot,
            row_steps,
        } => PortableRefTarget::TableRow {
            owner: Box::new(ref_to_p(owner)),
            slot: *slot,
            row_steps: ms(row_steps),
        },
        RefTarget::Temp { id, steps } => PortableRefTarget::Temp {
            id: *id,
            steps: ms(steps),
        },
        RefTarget::Heap { alloc_id, steps } => PortableRefTarget::Heap {
            alloc_id: *alloc_id,
            steps: ms(steps),
        },
        RefTarget::Shared { handle, steps } => PortableRefTarget::Shared {
            handle: *handle,
            steps: ms(steps),
        },
        RefTarget::ColumnSlice {
            owner,
            col_idx,
            steps,
        } => PortableRefTarget::ColumnSlice {
            owner: Box::new(ref_to_p(owner)),
            col_idx: *col_idx,
            steps: ms(steps),
        },
    }
}

fn p_to_ref(rt: &PortableRefTarget) -> Result<RefTarget, SnapshotError> {
    let ms = |s: &[PortableRefStep]| -> Result<Vec<RefStep>, SnapshotError> {
        s.iter()
            .map(|st| {
                Ok(match *st {
                    PortableRefStep::Field(f) => RefStep::Field(f),
                    PortableRefStep::Index(i) => RefStep::Index(
                        usize::try_from(i)
                            .map_err(|_| SnapshotError::LimitExceeded("step index".to_owned()))?,
                    ),
                    PortableRefStep::Downcast(d) => RefStep::Downcast(d),
                })
            })
            .collect()
    };
    Ok(match rt {
        PortableRefTarget::StaticBytes { bytes, steps } => RefTarget::StaticBytes {
            bytes: Arc::from(bytes.as_slice()),
            steps: ms(steps)?,
        },
        PortableRefTarget::Local {
            frame,
            local,
            steps,
        } => RefTarget::Local {
            frame: usize::try_from(*frame)
                .map_err(|_| SnapshotError::LimitExceeded("frame index".to_owned()))?,
            local: *local,
            steps: ms(steps)?,
        },
        PortableRefTarget::TableRow {
            owner,
            slot,
            row_steps,
        } => RefTarget::TableRow {
            owner: Box::new(p_to_ref(owner)?),
            slot: *slot,
            row_steps: ms(row_steps)?,
        },
        PortableRefTarget::Temp { id, steps } => RefTarget::Temp {
            id: *id,
            steps: ms(steps)?,
        },
        PortableRefTarget::Heap { alloc_id, steps } => RefTarget::Heap {
            alloc_id: *alloc_id,
            steps: ms(steps)?,
        },
        PortableRefTarget::Shared { handle, steps } => RefTarget::Shared {
            handle: *handle,
            steps: ms(steps)?,
        },
        PortableRefTarget::ColumnSlice {
            owner,
            col_idx,
            steps,
        } => RefTarget::ColumnSlice {
            owner: Box::new(p_to_ref(owner)?),
            col_idx: *col_idx,
            steps: ms(steps)?,
        },
    })
}

fn col_to_p(c: &ColumnData) -> PortableColumn {
    match c {
        ColumnData::Unit(v) => PortableColumn::Unit(v.len() as u32),
        ColumnData::Bool(v) => PortableColumn::Bool(v.clone()),
        ColumnData::I32(v) => PortableColumn::I32(v.clone()),
        ColumnData::I64(v) => PortableColumn::I64(v.clone()),
        ColumnData::U32(v) => PortableColumn::U32(v.clone()),
        ColumnData::U64(v) => PortableColumn::U64(v.clone()),
        ColumnData::F32(v) => PortableColumn::F32Bits(v.iter().map(|x| x.to_bits()).collect()),
        ColumnData::F64(v) => PortableColumn::F64Bits(v.iter().map(|x| x.to_bits()).collect()),
        ColumnData::Vec2(v) => {
            PortableColumn::Vec2Bits(v.iter().map(|a| [a[0].to_bits(), a[1].to_bits()]).collect())
        }
        ColumnData::Vec3(v) => PortableColumn::Vec3Bits(
            v.iter()
                .map(|a| [a[0].to_bits(), a[1].to_bits(), a[2].to_bits()])
                .collect(),
        ),
        ColumnData::Vec4(v) => PortableColumn::Vec4Bits(
            v.iter()
                .map(|a| [a[0].to_bits(), a[1].to_bits(), a[2].to_bits(), a[3].to_bits()])
                .collect(),
        ),
        ColumnData::Mat4(v) => {
            PortableColumn::Mat4Bits(v.iter().map(|a| a.map(f32::to_bits)).collect())
        }
        ColumnData::Generic(v) => PortableColumn::Generic(v.iter().map(val_to_p).collect()),
    }
}

fn p_to_col(c: &PortableColumn) -> Result<ColumnData, SnapshotError> {
    Ok(match c {
        PortableColumn::Unit(n) => ColumnData::Unit(vec![(); *n as usize]),
        PortableColumn::Bool(v) => ColumnData::Bool(v.clone()),
        PortableColumn::I32(v) => ColumnData::I32(v.clone()),
        PortableColumn::I64(v) => ColumnData::I64(v.clone()),
        PortableColumn::U32(v) => ColumnData::U32(v.clone()),
        PortableColumn::U64(v) => ColumnData::U64(v.clone()),
        PortableColumn::F32Bits(v) => ColumnData::F32(v.iter().map(|&x| f32::from_bits(x)).collect()),
        PortableColumn::F64Bits(v) => ColumnData::F64(v.iter().map(|&x| f64::from_bits(x)).collect()),
        PortableColumn::Vec2Bits(v) => ColumnData::Vec2(v.iter().map(|a| a.map(f32::from_bits)).collect()),
        PortableColumn::Vec3Bits(v) => ColumnData::Vec3(v.iter().map(|a| a.map(f32::from_bits)).collect()),
        PortableColumn::Vec4Bits(v) => ColumnData::Vec4(v.iter().map(|a| a.map(f32::from_bits)).collect()),
        PortableColumn::Mat4Bits(v) => ColumnData::Mat4(v.iter().map(|a| a.map(f32::from_bits)).collect()),
        PortableColumn::Generic(v) => {
            ColumnData::Generic(v.iter().map(p_to_val).collect::<Result<_, _>>()?)
        }
    })
}

fn val_to_p(v: &Value) -> PortableValue {
    match v {
        Value::Unit => PortableValue::Unit,
        Value::Bool(b) => PortableValue::Bool(*b),
        Value::I32(x) => PortableValue::I32(*x),
        Value::I64(x) => PortableValue::I64(*x),
        Value::U32(x) => PortableValue::U32(*x),
        Value::U64(x) => PortableValue::U64(*x),
        Value::F32(x) => PortableValue::F32Bits(x.to_bits()),
        Value::F64(x) => PortableValue::F64Bits(x.to_bits()),
        Value::Vec2(a) => PortableValue::Vec2Bits(a.map(f32::to_bits)),
        Value::Vec3(a) => PortableValue::Vec3Bits(a.map(f32::to_bits)),
        Value::Vec4(a) => PortableValue::Vec4Bits(a.map(f32::to_bits)),
        Value::Mat4(a) => PortableValue::Mat4Bits(a.map(f32::to_bits)),
        Value::Struct { id, fields } => PortableValue::Struct {
            id: id.0,
            fields: fields.iter().map(val_to_p).collect(),
        },
        Value::Enum {
            id,
            variant,
            payload,
        } => PortableValue::Enum {
            id: id.0,
            variant: *variant,
            payload: payload.iter().map(val_to_p).collect(),
        },
        Value::Tuple(e) => PortableValue::Tuple(e.iter().map(val_to_p).collect()),
        Value::Array(e) => PortableValue::Array(e.iter().map(val_to_p).collect()),
        Value::Table(t) => PortableValue::Table(PortableTable {
            table_id: t.table_id,
            arena_id: t.arena_id,
            struct_id: t.struct_id.map(|s| s.0),
            col_names: t.col_names.to_vec(),
            columns: t.columns.iter().map(col_to_p).collect(),
            slots: t
                .slots
                .iter()
                .map(|s| PortableSlotEntry {
                    gen: s.gen,
                    dense_idx: s.dense_idx,
                    alive: s.alive,
                    exhausted: s.exhausted,
                })
                .collect(),
            dense_to_slot: t.dense_to_slot.clone(),
            free_list: t.free_list.iter().copied().collect(),
            capacity: t.capacity,
            alloc_events: t.alloc_events,
            frozen: t.frozen.as_ref().map(|b| b.to_vec()),
        }),
        Value::Columns(c) => PortableValue::Columns(PortableColumns {
            struct_id: c.struct_id.map(|s| s.0),
            col_names: c.col_names.to_vec(),
            columns: c.columns.iter().map(col_to_p).collect(),
            len: c.len,
            capacity: c.capacity,
        }),
        Value::ColumnsView { owner, fields, len } => PortableValue::ColumnsView {
            owner: Box::new(ref_to_p(owner)),
            fields: fields.clone(),
            len: *len,
        },
        Value::Handle(h) => PortableValue::Handle {
            table_id: h.table_id,
            slot: h.slot,
            gen: h.gen,
        },
        Value::Func(fid) => PortableValue::Func(fid.0),
        Value::Ref(rt) => PortableValue::Ref(ref_to_p(rt)),
        Value::Slice { target, start, len } => PortableValue::Slice {
            target: ref_to_p(target),
            start: *start as u64,
            len: *len as u64,
        },
    }
}

fn p_to_val(v: &PortableValue) -> Result<Value, SnapshotError> {
    Ok(match v {
        PortableValue::Unit => Value::Unit,
        PortableValue::Bool(b) => Value::Bool(*b),
        PortableValue::I32(x) => Value::I32(*x),
        PortableValue::I64(x) => Value::I64(*x),
        PortableValue::U32(x) => Value::U32(*x),
        PortableValue::U64(x) => Value::U64(*x),
        PortableValue::F32Bits(x) => Value::F32(f32::from_bits(*x)),
        PortableValue::F64Bits(x) => Value::F64(f64::from_bits(*x)),
        PortableValue::Vec2Bits(a) => Value::Vec2(a.map(f32::from_bits)),
        PortableValue::Vec3Bits(a) => Value::Vec3(a.map(f32::from_bits)),
        PortableValue::Vec4Bits(a) => Value::Vec4(a.map(f32::from_bits)),
        PortableValue::Mat4Bits(a) => Value::Mat4(a.map(f32::from_bits)),
        PortableValue::Struct { id, fields } => Value::Struct {
            id: StructId(*id),
            fields: fields.iter().map(p_to_val).collect::<Result<_, _>>()?,
        },
        PortableValue::Enum {
            id,
            variant,
            payload,
        } => Value::Enum {
            id: EnumId(*id),
            variant: *variant,
            payload: payload.iter().map(p_to_val).collect::<Result<_, _>>()?,
        },
        PortableValue::Tuple(e) => Value::Tuple(e.iter().map(p_to_val).collect::<Result<_, _>>()?),
        PortableValue::Array(e) => Value::Array(e.iter().map(p_to_val).collect::<Result<_, _>>()?),
        PortableValue::Table(t) => {
            let mut inst = TableInstance::new(t.table_id, t.struct_id.map(StructId), Vec::new(), 0);
            inst.arena_id = t.arena_id;
            inst.col_names = t.col_names.clone().into();
            inst.columns = t.columns.iter().map(p_to_col).collect::<Result<_, _>>()?;
            inst.slots = t
                .slots
                .iter()
                .map(|s| SlotEntry {
                    gen: s.gen,
                    dense_idx: s.dense_idx,
                    alive: s.alive,
                    exhausted: s.exhausted,
                })
                .collect();
            inst.dense_to_slot = t.dense_to_slot.clone();
            inst.free_list = VecDeque::from(t.free_list.clone());
            inst.capacity = t.capacity;
            inst.alloc_events = t.alloc_events;
            inst.frozen = t.frozen.as_ref().map(|b| Arc::from(b.as_slice()));
            Value::Table(inst)
        }
        PortableValue::Columns(c) => {
            let mut inst = ColumnsInstance::new(c.struct_id.map(StructId), Vec::new(), 0);
            inst.col_names = c.col_names.clone().into();
            inst.columns = c.columns.iter().map(p_to_col).collect::<Result<_, _>>()?;
            inst.len = c.len;
            inst.capacity = c.capacity;
            Value::Columns(inst)
        }
        PortableValue::ColumnsView { owner, fields, len } => Value::ColumnsView {
            owner: Box::new(p_to_ref(owner)?),
            fields: fields.clone(),
            len: *len,
        },
        PortableValue::Handle {
            table_id,
            slot,
            gen,
        } => Value::Handle(HandleValue {
            table_id: *table_id,
            slot: *slot,
            gen: *gen,
        }),
        PortableValue::Func(fid) => Value::Func(FuncId(*fid)),
        PortableValue::Ref(rt) => Value::Ref(p_to_ref(rt)?),
        PortableValue::Slice { target, start, len } => Value::Slice {
            target: p_to_ref(target)?,
            start: usize::try_from(*start)
                .map_err(|_| SnapshotError::LimitExceeded("slice start".to_owned()))?,
            len: usize::try_from(*len)
                .map_err(|_| SnapshotError::LimitExceeded("slice len".to_owned()))?,
        },
    })
}

fn place_to_p(p: &Place) -> PortablePlace {
    PortablePlace {
        local: p.local.0,
        projections: p
            .projections
            .iter()
            .map(|pr| match *pr {
                Projection::Field(i) => PortableProjection::Field(i),
                Projection::Index(l) => PortableProjection::Index(l.0),
                Projection::Downcast(i) => PortableProjection::Downcast(i),
                Projection::Deref => PortableProjection::Deref,
            })
            .collect(),
    }
}

fn p_to_place(p: &PortablePlace) -> Place {
    Place {
        local: LocalId(p.local),
        projections: p
            .projections
            .iter()
            .map(|pr| match *pr {
                PortableProjection::Field(i) => Projection::Field(i),
                PortableProjection::Index(l) => Projection::Index(LocalId(l)),
                PortableProjection::Downcast(i) => Projection::Downcast(i),
                PortableProjection::Deref => Projection::Deref,
            })
            .collect(),
    }
}

fn frame_to_p(f: &VmFrameSnapshot) -> PortableFrame {
    PortableFrame {
        func_id: f.func_id.0,
        invocation: f.invocation,
        span_file: f.call_span.file,
        span_start: f.call_span.start,
        span_end: f.call_span.end,
        locals: f.locals.iter().map(|l| l.as_ref().map(val_to_p)).collect(),
        block: f.block.0,
        stmt_idx: f.stmt_idx as u32,
        dst: f.dst.as_ref().map(place_to_p),
        ret_block: f.ret_block.0,
        is_boundary: f.is_boundary,
    }
}

fn p_to_frame(f: &PortableFrame) -> Result<VmFrameSnapshot, SnapshotError> {
    let mut call_span = Span::synthetic();
    call_span.file = f.span_file;
    call_span.start = f.span_start;
    call_span.end = f.span_end;
    Ok(VmFrameSnapshot {
        func_id: FuncId(f.func_id),
        invocation: f.invocation,
        call_span,
        locals: f
            .locals
            .iter()
            .map(|l| l.as_ref().map(p_to_val).transpose())
            .collect::<Result<_, _>>()?,
        block: BlockId(f.block),
        stmt_idx: f.stmt_idx as usize,
        dst: f.dst.as_ref().map(p_to_place),
        ret_block: BlockId(f.ret_block),
        is_boundary: f.is_boundary,
    })
}

fn cref_to_p(c: &VmCompactRefSnapshot) -> PortableCompactRef {
    match c {
        VmCompactRefSnapshot::Local { frame, local } => PortableCompactRef::Local {
            frame: *frame,
            local: *local,
        },
        VmCompactRefSnapshot::Heap(id) => PortableCompactRef::Heap(*id),
        VmCompactRefSnapshot::Temp(id) => PortableCompactRef::Temp(*id),
        VmCompactRefSnapshot::Full(rt) => PortableCompactRef::Full(ref_to_p(rt)),
    }
}

fn p_to_cref(c: &PortableCompactRef) -> Result<VmCompactRefSnapshot, SnapshotError> {
    Ok(match c {
        PortableCompactRef::Local { frame, local } => VmCompactRefSnapshot::Local {
            frame: *frame,
            local: *local,
        },
        PortableCompactRef::Heap(id) => VmCompactRefSnapshot::Heap(*id),
        PortableCompactRef::Temp(id) => VmCompactRefSnapshot::Temp(*id),
        PortableCompactRef::Full(rt) => VmCompactRefSnapshot::Full(p_to_ref(rt)?),
    })
}

fn wait_kind_from_u8(v: u8) -> Result<ParkedWaitKind, SnapshotError> {
    Ok(match v {
        0 => ParkedWaitKind::None,
        1 => ParkedWaitKind::ChanRecv,
        2 => ParkedWaitKind::ChanSend,
        3 => ParkedWaitKind::Lock,
        4 => ParkedWaitKind::Timer,
        5 => ParkedWaitKind::Socket,
        6 => ParkedWaitKind::NetWait,
        7 => ParkedWaitKind::Slot,
        8 => ParkedWaitKind::Join,
        9 => ParkedWaitKind::Select,
        other => {
            return Err(SnapshotError::InvalidData(format!(
                "invalid wait kind {other}"
            )));
        }
    })
}

fn sched_to_p(s: &VmSchedulerSnapshot, resume_active: bool, quantum_end: u64) -> PortableScheduler {
    PortableScheduler {
        root_task: s.root_task,
        active_task: s.active_task,
        tasks: s
            .tasks
            .iter()
            .map(|(&tid, t)| {
                (
                    tid,
                    PortableTask {
                        task_id: tid,
                        parent: t.parent,
                        scope_id: t.scope_id,
                        base_depth: t.base_depth as u32,
                        top_depth: t.top_depth as u32,
                        started: t.started,
                        terminal: t.terminal,
                        cancelled: t.cancelled,
                        is_slot_priority: t.is_slot_priority,
                        wait_kind: t.wait_kind as u8,
                        saved_frames: t.saved_frames.as_ref().map(|cf| PortableCompactFrame {
                            frame_count: cf.frame_count,
                            bytes: cf.bytes.clone(),
                            cold: cf.cold.as_ref().map(|c| PortableCompactCold {
                                values: c.values.iter().map(val_to_p).collect(),
                                places: c.places.iter().map(place_to_p).collect(),
                            }),
                        }),
                        wait: t.wait.as_ref().map(|w| PortableWaitState {
                            kind: w.kind as u8,
                            target: w.target,
                            deadline_ns: w.deadline_ns,
                            dst: w.dst.map(|l| l.0),
                            dst_spill: w.dst_spill.as_ref().map(place_to_p),
                            next: w.next.0,
                            span_file: w.span.file,
                            span_start: w.span.start,
                            span_end: w.span.end,
                            payload: match &w.payload {
                                VmWaitPayloadSnapshot::ChanRecv { out_ref } => {
                                    PortableWaitPayload::ChanRecv {
                                        out_ref: cref_to_p(out_ref),
                                    }
                                }
                                VmWaitPayloadSnapshot::ChanSend { rej_ref } => {
                                    PortableWaitPayload::ChanSend {
                                        rej_ref: cref_to_p(rej_ref),
                                    }
                                }
                                VmWaitPayloadSnapshot::LockAcquire => {
                                    PortableWaitPayload::LockAcquire
                                }
                                VmWaitPayloadSnapshot::LockWith { callback, extra } => {
                                    PortableWaitPayload::LockWith {
                                        callback: callback.0,
                                        extra: *extra,
                                    }
                                }
                                VmWaitPayloadSnapshot::Socket(a) => {
                                    PortableWaitPayload::Socket(PortableSocketArgs {
                                        cap: a.cap.clone(),
                                        method: a.method.clone(),
                                        call_method: a.call_method.clone(),
                                        call_args: a.call_args.iter().map(val_to_p).collect(),
                                        slice_target: a
                                            .slice_target
                                            .as_ref()
                                            .map(|(r, st, ln)| (cref_to_p(r), *st as u64, *ln as u64)),
                                    })
                                }
                                VmWaitPayloadSnapshot::NetWait(n) => {
                                    PortableWaitPayload::NetWait(PortableNetWaitArgs {
                                        listener: n.listener,
                                        streams: n.streams.clone(),
                                        chan: n.chan,
                                        chan_open: n.chan_open,
                                        out_stream: cref_to_p(&n.out_stream),
                                        out_ready: cref_to_p(&n.out_ready),
                                        out_msg: cref_to_p(&n.out_msg),
                                    })
                                }
                                VmWaitPayloadSnapshot::Slot(sl) => {
                                    PortableWaitPayload::Slot(PortableSlotArgs {
                                        task_fn: sl.task_fn.0,
                                        on_cancel: sl.on_cancel.map(|f| f.0),
                                        discard: sl.discard.map(|f| f.0),
                                        context: sl.context,
                                    })
                                }
                                VmWaitPayloadSnapshot::Join => PortableWaitPayload::Join,
                                VmWaitPayloadSnapshot::Select(chans) => PortableWaitPayload::Select(chans.clone()),
                            },
                        }),
                        committed: t.committed.as_ref().map(|o| match o {
                            VmWaitOutcomeSnapshot::RecvItem(v) => {
                                PortableWaitOutcome::RecvItem(val_to_p(v))
                            }
                            VmWaitOutcomeSnapshot::RecvClosed => PortableWaitOutcome::RecvClosed,
                            VmWaitOutcomeSnapshot::RecvTimedOut => PortableWaitOutcome::RecvTimedOut,
                            VmWaitOutcomeSnapshot::RecvCancelled => {
                                PortableWaitOutcome::RecvCancelled
                            }
                            VmWaitOutcomeSnapshot::SendOk => PortableWaitOutcome::SendOk,
                            VmWaitOutcomeSnapshot::SendClosed(v) => {
                                PortableWaitOutcome::SendClosed(val_to_p(v))
                            }
                            VmWaitOutcomeSnapshot::SendTimedOut(v) => {
                                PortableWaitOutcome::SendTimedOut(val_to_p(v))
                            }
                            VmWaitOutcomeSnapshot::SendCancelled(v) => {
                                PortableWaitOutcome::SendCancelled(val_to_p(v))
                            }
                            VmWaitOutcomeSnapshot::LockGranted => PortableWaitOutcome::LockGranted,
                            VmWaitOutcomeSnapshot::ScopeJoined(rc) => {
                                PortableWaitOutcome::ScopeJoined(*rc)
                            }
                            VmWaitOutcomeSnapshot::SlotAdmitted(h) => {
                                PortableWaitOutcome::SlotAdmitted(*h)
                            }
                            VmWaitOutcomeSnapshot::SocketDone(Ok(v)) => {
                                PortableWaitOutcome::SocketDoneOk(val_to_p(v))
                            }
                            VmWaitOutcomeSnapshot::SocketDone(Err(code)) => {
                                PortableWaitOutcome::SocketDoneTrap(*code as u32)
                            }
                            VmWaitOutcomeSnapshot::NetWaitDone(c) => {
                                PortableWaitOutcome::NetWaitDone(*c)
                            }
                            VmWaitOutcomeSnapshot::TimerFired => PortableWaitOutcome::TimerFired,
                            VmWaitOutcomeSnapshot::ChanSelectReady(idx) => PortableWaitOutcome::ChanSelectReady(*idx),
                        }),
                        pending_start: t.pending_start.as_ref().map(|p| PortablePendingStart {
                            func_id: p.func_id.0,
                            context: p.context,
                            on_cancel: p.on_cancel.map(|f| f.0),
                            discard: p.discard.map(|f| f.0),
                        }),
                        lock_guards: t.lock_guards.as_ref().map(|gs| {
                            gs.iter()
                                .map(|g| PortableLockGuard {
                                    lock_id: g.lock_id,
                                    heap_id: g.heap_id,
                                    frame_depth: g.frame_depth as u32,
                                    caller_dst_local: g.caller_dst_local.map(|l| l.0),
                                    caller_dst_spill: g.caller_dst_spill.as_ref().map(place_to_p),
                                    caller_next: g.caller_next.0,
                                    span_file: g.span.file,
                                    span_start: g.span.start,
                                    span_end: g.span.end,
                                })
                                .collect()
                        }),
                        pending_trap: t.pending_trap,
                        polled_at_gen: t.polled_at_gen,
                    },
                )
            })
            .collect(),
        scopes: s
            .scopes
            .iter()
            .map(|(&sid, sc)| {
                (
                    sid,
                    PortableSchedScope {
                        owner_task: sc.owner_task,
                        limit: sc.limit.map(|n| n as u64),
                        running_limit: sc.running_limit.map(|n| n as u64),
                        live: sc.live as u64,
                        admitted: sc.admitted,
                        cancelled: sc.cancelled,
                        traps: sc.traps.clone(),
                        child_tasks: sc.child_tasks.clone(),
                        pending_admission: sc.pending_admission.clone(),
                        join_waiters: sc.join_waiters.clone(),
                        cleanups: sc.cleanups.iter().map(|&(t, f, c)| (t, f.0, c)).collect(),
                        cleanups_run: sc.cleanups_run,
                    },
                )
            })
            .collect(),
        ready: s.ready.clone(),
        priority_ready: s.priority_ready.clone(),
        timers: s.timers.iter().map(|&(dl, t, k)| (dl, t, k as u8)).collect(),
        net_waiters: s.net_waiters.clone(),
        chan_net_waiters: s.chan_net_waiters.clone(),
        net_progress_gen: s.net_progress_gen,
        quantum_yielded: s.quantum_yielded.clone(),
        virtual_now_ns: s.virtual_now_ns,
        yield_quantum: s.yield_quantum,
        next_inline_scope: s.next_inline_scope,
        resume_active,
        quantum_end,
    }
}

fn trap_code_from_u32(v: u32) -> Result<TrapCode, SnapshotError> {
    TrapCode::from_u32(v)
        .ok_or_else(|| SnapshotError::InvalidData(format!("unknown TrapCode {v}")))
}

fn p_to_sched(s: &PortableScheduler) -> Result<VmSchedulerSnapshot, SnapshotError> {
    let mut tasks = BTreeMap::new();
    for (&tid, t) in &s.tasks {
        let wait = match &t.wait {
            Some(w) => {
                let mut span = Span::synthetic();
                span.file = w.span_file;
                span.start = w.span_start;
                span.end = w.span_end;
                let payload = match &w.payload {
                    PortableWaitPayload::ChanRecv { out_ref } => VmWaitPayloadSnapshot::ChanRecv {
                        out_ref: p_to_cref(out_ref)?,
                    },
                    PortableWaitPayload::ChanSend { rej_ref } => VmWaitPayloadSnapshot::ChanSend {
                        rej_ref: p_to_cref(rej_ref)?,
                    },
                    PortableWaitPayload::LockAcquire => VmWaitPayloadSnapshot::LockAcquire,
                    PortableWaitPayload::LockWith { callback, extra } => {
                        VmWaitPayloadSnapshot::LockWith {
                            callback: FuncId(*callback),
                            extra: *extra,
                        }
                    }
                    PortableWaitPayload::Socket(a) => {
                        VmWaitPayloadSnapshot::Socket(VmSocketArgsSnapshot {
                            cap: a.cap.clone(),
                            method: a.method.clone(),
                            call_method: a.call_method.clone(),
                            call_args: a.call_args.iter().map(p_to_val).collect::<Result<_, _>>()?,
                            slice_target: a
                                .slice_target
                                .as_ref()
                                .map(|(r, st, ln)| {
                                    Ok((
                                        p_to_cref(r)?,
                                        usize::try_from(*st).map_err(|_| {
                                            SnapshotError::LimitExceeded("slice start".to_owned())
                                        })?,
                                        usize::try_from(*ln).map_err(|_| {
                                            SnapshotError::LimitExceeded("slice len".to_owned())
                                        })?,
                                    ))
                                })
                                .transpose()?,
                        })
                    }
                    PortableWaitPayload::NetWait(n) => {
                        VmWaitPayloadSnapshot::NetWait(VmNetWaitArgsSnapshot {
                            listener: n.listener,
                            streams: n.streams.clone(),
                            chan: n.chan,
                            chan_open: n.chan_open,
                            out_stream: p_to_cref(&n.out_stream)?,
                            out_ready: p_to_cref(&n.out_ready)?,
                            out_msg: p_to_cref(&n.out_msg)?,
                        })
                    }
                    PortableWaitPayload::Slot(sl) => {
                        VmWaitPayloadSnapshot::Slot(VmSlotArgsSnapshot {
                            task_fn: FuncId(sl.task_fn),
                            on_cancel: sl.on_cancel.map(FuncId),
                            discard: sl.discard.map(FuncId),
                            context: sl.context,
                        })
                    }
                    PortableWaitPayload::Join => VmWaitPayloadSnapshot::Join,
                    PortableWaitPayload::Select(chans) => VmWaitPayloadSnapshot::Select(chans.clone()),
                };
                Some(VmWaitStateSnapshot {
                    kind: wait_kind_from_u8(w.kind)?,
                    target: w.target,
                    deadline_ns: w.deadline_ns,
                    dst: w.dst.map(LocalId),
                    dst_spill: w.dst_spill.as_ref().map(p_to_place),
                    next: BlockId(w.next),
                    span,
                    payload,
                })
            }
            None => None,
        };
        let committed = match &t.committed {
            Some(o) => Some(match o {
                PortableWaitOutcome::RecvItem(v) => VmWaitOutcomeSnapshot::RecvItem(p_to_val(v)?),
                PortableWaitOutcome::RecvClosed => VmWaitOutcomeSnapshot::RecvClosed,
                PortableWaitOutcome::RecvTimedOut => VmWaitOutcomeSnapshot::RecvTimedOut,
                PortableWaitOutcome::RecvCancelled => VmWaitOutcomeSnapshot::RecvCancelled,
                PortableWaitOutcome::SendOk => VmWaitOutcomeSnapshot::SendOk,
                PortableWaitOutcome::SendClosed(v) => {
                    VmWaitOutcomeSnapshot::SendClosed(p_to_val(v)?)
                }
                PortableWaitOutcome::SendTimedOut(v) => {
                    VmWaitOutcomeSnapshot::SendTimedOut(p_to_val(v)?)
                }
                PortableWaitOutcome::SendCancelled(v) => {
                    VmWaitOutcomeSnapshot::SendCancelled(p_to_val(v)?)
                }
                PortableWaitOutcome::LockGranted => VmWaitOutcomeSnapshot::LockGranted,
                PortableWaitOutcome::ScopeJoined(rc) => VmWaitOutcomeSnapshot::ScopeJoined(*rc),
                PortableWaitOutcome::SlotAdmitted(h) => VmWaitOutcomeSnapshot::SlotAdmitted(*h),
                PortableWaitOutcome::SocketDoneOk(v) => {
                    VmWaitOutcomeSnapshot::SocketDone(Ok(p_to_val(v)?))
                }
                PortableWaitOutcome::SocketDoneTrap(c) => {
                    VmWaitOutcomeSnapshot::SocketDone(Err(trap_code_from_u32(*c)?))
                }
                PortableWaitOutcome::NetWaitDone(c) => VmWaitOutcomeSnapshot::NetWaitDone(*c),
                PortableWaitOutcome::TimerFired => VmWaitOutcomeSnapshot::TimerFired,
                PortableWaitOutcome::ChanSelectReady(idx) => VmWaitOutcomeSnapshot::ChanSelectReady(*idx),
            }),
            None => None,
        };
        let saved_frames = match &t.saved_frames {
            Some(cf) => Some(VmCompactFrameSnapshot {
                frame_count: cf.frame_count,
                bytes: cf.bytes.clone(),
                cold: match &cf.cold {
                    Some(c) => Some(VmCompactColdSnapshot {
                        values: c.values.iter().map(p_to_val).collect::<Result<_, _>>()?,
                        places: c.places.iter().map(p_to_place).collect(),
                    }),
                    None => None,
                },
            }),
            None => None,
        };
        let lock_guards = t.lock_guards.as_ref().map(|gs| {
            gs.iter()
                .map(|g| {
                    let mut span = Span::synthetic();
                    span.file = g.span_file;
                    span.start = g.span_start;
                    span.end = g.span_end;
                    VmLockGuardSnapshot {
                        lock_id: g.lock_id,
                        heap_id: g.heap_id,
                        frame_depth: g.frame_depth as usize,
                        caller_dst_local: g.caller_dst_local.map(LocalId),
                        caller_dst_spill: g.caller_dst_spill.as_ref().map(p_to_place),
                        caller_next: BlockId(g.caller_next),
                        span,
                    }
                })
                .collect()
        });
        tasks.insert(
            tid,
            VmTaskSnapshot {
                parent: t.parent,
                scope_id: t.scope_id,
                base_depth: t.base_depth as usize,
                top_depth: t.top_depth as usize,
                started: t.started,
                terminal: t.terminal,
                cancelled: t.cancelled,
                is_slot_priority: t.is_slot_priority,
                wait_kind: wait_kind_from_u8(t.wait_kind)?,
                saved_frames,
                wait,
                committed,
                pending_start: t.pending_start.as_ref().map(|p| VmPendingStartSnapshot {
                    func_id: FuncId(p.func_id),
                    context: p.context,
                    on_cancel: p.on_cancel.map(FuncId),
                    discard: p.discard.map(FuncId),
                }),
                lock_guards,
                pending_trap: t.pending_trap,
                polled_at_gen: t.polled_at_gen,
            },
        );
    }
    let scopes = s
        .scopes
        .iter()
        .map(|(&sid, sc)| {
            let limit = sc
                .limit
                .map(usize::try_from)
                .transpose()
                .map_err(|_| SnapshotError::LimitExceeded(format!("sched scope {sid} limit exceeds usize")))?;
            let running_limit = sc
                .running_limit
                .map(usize::try_from)
                .transpose()
                .map_err(|_| SnapshotError::LimitExceeded(format!("sched scope {sid} running_limit exceeds usize")))?;
            Ok((
                sid,
                VmSchedScopeSnapshot {
                    owner_task: sc.owner_task,
                    limit,
                    running_limit,
                    deadline_ns: None,
                    timed_out: false,
                    live: sc.live as usize,
                    admitted: sc.admitted,
                    completed: 0,
                    cancelled_count: 0,
                    cancelled: sc.cancelled,
                    traps: sc.traps.clone(),
                    child_tasks: sc.child_tasks.clone(),
                    pending_admission: sc.pending_admission.clone(),
                    join_waiters: sc.join_waiters.clone(),
                    cleanups: sc.cleanups.iter().map(|&(t, f, c)| (t, FuncId(f), c)).collect(),
                    cleanups_run: sc.cleanups_run,
                },
            ))
        })
        .collect::<Result<_, SnapshotError>>()?;
    let timers = s
        .timers
        .iter()
        .map(|&(dl, t, k)| Ok((dl, t, wait_kind_from_u8(k)?)))
        .collect::<Result<_, SnapshotError>>()?;
    Ok(VmSchedulerSnapshot {
        root_task: s.root_task,
        active_task: s.active_task,
        tasks,
        scopes,
        ready: s.ready.clone(),
        priority_ready: s.priority_ready.clone(),
        timers,
        net_waiters: s.net_waiters.clone(),
        chan_net_waiters: s.chan_net_waiters.clone(),
        net_progress_gen: s.net_progress_gen,
        quantum_yielded: s.quantum_yielded.clone(),
        virtual_now_ns: s.virtual_now_ns,
        yield_quantum: s.yield_quantum,
        next_inline_scope: s.next_inline_scope,
    })
}
