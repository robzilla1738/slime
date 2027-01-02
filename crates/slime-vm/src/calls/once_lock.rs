//! VM runtime support for dynamic `OnceLock<T>` handles and `FatPtrClone`.

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

#[derive(Clone, Debug)]
pub(crate) enum DynOnceState {
    Empty,
    Initializing(u32),
    Ready(u64),
}

#[derive(Clone, Debug)]
pub(crate) struct DynOnceCell {
    pub(crate) state: DynOnceState,
    pub(crate) refcount: u64,
}

impl<'m> Vm<'m> {
    pub(crate) fn abort_once_locks_for_task(&mut self, task_id: u32) {
        for cell in self.dyn_once_locks.values_mut() {
            if matches!(cell.state, DynOnceState::Initializing(owner) if owner == task_id) {
                cell.state = DynOnceState::Empty;
            }
        }
    }

    pub(crate) fn exec_once_lock_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        args: Vec<Value>,
        ret_is_ref: bool,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        match intr {
            MirIntrinsic::OnceLockNew { elem_ty, once_struct } => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(layout::allocation_width(self.module, &elem_ty));
                self.dyn_once_locks.insert(
                    id,
                    DynOnceCell { state: DynOnceState::Empty, refcount: 1 },
                );
                Ok(Value::Struct { id: once_struct, fields: vec![Value::U64(id)] })
            }
            MirIntrinsic::OnceLockClone { once_struct } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockClone")?;
                let Some(cell) = self.dyn_once_locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock dropped", span));
                };
                cell.refcount = cell.refcount.saturating_add(1);
                Ok(Value::Struct { id: once_struct, fields: vec![Value::U64(h)] })
            }
            MirIntrinsic::OnceLockDrop { drop_fn, .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockDrop")?;
                let Some(cell) = self.dyn_once_locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock double-drop", span));
                };
                if cell.refcount > 1 {
                    cell.refcount -= 1;
                    return Ok(Value::Unit);
                }
                let cell = self.dyn_once_locks.remove(&h).expect("once cell");
                if let DynOnceState::Ready(hid) = cell.state {
                    if let Some(df) = drop_fn {
                        let _ = self.run_nested_call(
                            df,
                            vec![Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() })],
                            span,
                            caps,
                            tracer,
                        )?;
                    }
                    let _ = self.heap_cells.remove(&hid);
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }
            MirIntrinsic::OnceLockIsInit { .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockIsInit")?;
                let Some(cell) = self.dyn_once_locks.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock dropped", span));
                };
                Ok(Value::Bool(matches!(cell.state, DynOnceState::Ready(_))))
            }
            MirIntrinsic::OnceLockBegin { .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockBegin")?;
                let Some(cell) = self.dyn_once_locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock dropped", span));
                };
                match cell.state {
                    DynOnceState::Ready(_) => Ok(Value::U32(0)),
                    DynOnceState::Initializing(owner) if owner == self.task_id => {
                        Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant OnceLock initialization", span))
                    }
                    DynOnceState::Initializing(_) => {
                        Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "concurrent OnceLock init conflict in single-task VM", span))
                    }
                    DynOnceState::Empty => {
                        cell.state = DynOnceState::Initializing(self.task_id);
                        Ok(Value::U32(1))
                    }
                }
            }
            MirIntrinsic::OnceLockCommit { .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockCommit")?;
                let val = args.into_iter().nth(1).ok_or_else(|| VmError::Runtime("OnceLockCommit expects value".into()))?;
                let hid = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(hid, val);
                let Some(cell) = self.dyn_once_locks.get_mut(&h) else {
                    let _ = self.heap_cells.remove(&hid);
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock dropped", span));
                };
                cell.state = DynOnceState::Ready(hid);
                Ok(Value::Unit)
            }
            MirIntrinsic::OnceLockAbort { .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockAbort")?;
                if let Some(cell) = self.dyn_once_locks.get_mut(&h) {
                    if matches!(cell.state, DynOnceState::Initializing(_)) {
                        cell.state = DynOnceState::Empty;
                    }
                }
                Ok(Value::Unit)
            }
            MirIntrinsic::OnceLockRead { .. } => {
                let h = Self::extract_carrier_u64(args.first().unwrap_or(&Value::Unit), "OnceLockRead")?;
                let Some(cell) = self.dyn_once_locks.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "OnceLock dropped", span));
                };
                let DynOnceState::Ready(hid) = cell.state else {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "OnceLock read before initialization", span));
                };
                if ret_is_ref {
                    Ok(Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }))
                } else {
                    self.heap_cells
                        .get(&hid)
                        .cloned()
                        .ok_or_else(|| VmError::Runtime("missing OnceLock cell storage".into()))
                }
            }
            MirIntrinsic::FatPtrClone { fat_struct } => {
                let fat = args.first().ok_or_else(|| VmError::Runtime("FatPtrClone expects 1 argument".into()))?;
                let (data_id, vt_id) = Self::extract_fat_pair(fat)?;
                let vt = VtableId(vt_id as u32);
                if !self.module.copy_env_vtables.contains(&vt) {
                    return Err(self.record_trap(
                        TrapCode::Panic,
                        TrapOperandKind::None,
                        data_id,
                        vt_id,
                        "cannot clone closure with non-Copy or borrowed captures",
                        span,
                    ));
                }
                if data_id == 0 {
                    return Ok(Value::Struct {
                        id: fat_struct,
                        fields: vec![Value::U64(0), Value::U64(vt_id)],
                    });
                }
                let Some(val) = self.heap_cells.get(&data_id).cloned() else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        data_id,
                        vt_id,
                        "FatPtrClone on dropped closure",
                        span,
                    ));
                };
                let width = self
                    .module
                    .vtables
                    .get(vt.index())
                    .map_or(0, |v| layout::allocation_width(self.module, &v.concrete_ty));
                self.record_alloc(width);
                let new_id = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(new_id, val);
                self.fat_cell_vtables.insert(new_id, vt);
                Ok(Value::Struct {
                    id: fat_struct,
                    fields: vec![Value::U64(new_id), Value::U64(vt_id)],
                })
            }
            _ => unreachable!("non-OnceLock intrinsic routed to exec_once_lock_intrinsic"),
        }
    }
}
