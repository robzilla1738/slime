use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_calls_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        mut args: Vec<Value>,
        ret_is_ref: bool,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        match intr {
            MirIntrinsic::SharedNew { shared_struct, inner_ty } => {
                let val = args
                    .pop()
                    .ok_or_else(|| VmError::Runtime("SharedNew expects 1 argument".into()))?;
                let id = self.next_shared_id;
                self.next_shared_id += 1;
                self.record_alloc(layout::allocation_width(self.module, &inner_ty).saturating_add(16));
                self.shared_cells
                    .insert(id, (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(val)));
                Ok(Value::Struct {
                    id: shared_struct,
                    fields: vec![Value::U64(id)],
                })
            }

            MirIntrinsic::SharedClone { shared_struct } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedClone expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((rc, _, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> clone on dropped handle",
                        span,
                    ));
                };
                rc.fetch_add(1, Ordering::Relaxed);
                Ok(Value::Struct {
                    id: shared_struct,
                    fields: vec![Value::U64(h)],
                })
            }

            MirIntrinsic::SharedGet { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedGet expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((_, _, Some(val))) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> deref on dropped handle",
                        span,
                    ));
                };
                if ret_is_ref {
                    Ok(Value::Ref(RefTarget::Shared {
                        handle: h,
                        steps: Vec::new(),
                    }))
                } else {
                    Ok(val.clone())
                }
            }

            MirIntrinsic::SharedRefCount { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first().ok_or_else(|| {
                        VmError::Runtime("SharedRefCount expects 1 argument".into())
                    })?,
                    "Shared",
                )?;
                let rc = self
                    .shared_cells
                    .get(&h)
                    .map_or(0, |(c, _, _)| c.load(Ordering::Acquire));
                Ok(Value::U64(rc))
            }

            MirIntrinsic::SharedDrop { drop_fn, .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedDrop expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((rc, _, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> double-drop",
                        span,
                    ));
                };
                if rc.fetch_sub(1, Ordering::AcqRel) == 1 {
                    let (val, wc) = {
                        let Some((_, wc, slot)) = self.shared_cells.get_mut(&h) else {
                            return Err(VmError::Runtime("Shared<T> slot vanished during drop".into()));
                        };
                        (slot.take().ok_or_else(|| VmError::Runtime("Shared<T> payload already dropped".into()))?, Arc::clone(wc))
                    };
                    if let Some(df) = drop_fn {
                        if matches!(
                            self.module.functions[df.index()]
                                .locals
                                .first()
                                .map(|l| &l.ty),
                            Some(Type::Ref { .. })
                        ) {
                            let hid = self.next_heap_id;
                            self.next_heap_id += 1;
                            self.heap_cells.insert(hid, val);
                            let res = self.run_nested_call(
                                df,
                                vec![Value::Ref(RefTarget::Heap {
                                    alloc_id: hid,
                                    steps: Vec::new(),
                                })],
                                span,
                                caps,
                                tracer,
                            );
                            let _ = self.heap_cells.remove(&hid);
                            let _ = res?;
                        } else {
                            let _ = self.run_nested_call(df, vec![val], span, caps, tracer)?;
                        }
                    } else {
                        dismantle_value(val);
                    }
                    if wc.fetch_sub(1, Ordering::AcqRel) == 1 {
                        self.shared_cells.remove(&h);
                        self.free_count += 1;
                        self.drop_count += 1;
                    }
                }
                Ok(Value::Unit)
            }

            MirIntrinsic::WeakDowngrade { weak_struct, .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakDowngrade expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((_, wc, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Weak downgrade on dropped Shared<T>",
                        span,
                    ));
                };
                wc.fetch_add(1, Ordering::Relaxed);
                Ok(Value::Struct {
                    id: weak_struct,
                    fields: vec![Value::U64(h)],
                })
            }

            MirIntrinsic::WeakClone { weak_struct } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakClone expects 1 argument".into()))?,
                    "Weak",
                )?;
                let Some((_, wc, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Weak<T> clone on dropped handle",
                        span,
                    ));
                };
                wc.fetch_add(1, Ordering::Relaxed);
                Ok(Value::Struct {
                    id: weak_struct,
                    fields: vec![Value::U64(h)],
                })
            }

            MirIntrinsic::WeakUpgrade { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakUpgrade expects 1 argument".into()))?,
                    "Weak",
                )?;
                let upgraded = match self.shared_cells.get(&h) {
                    Some((rc, _, Some(_))) => {
                        let mut cur = rc.load(Ordering::Acquire);
                        loop {
                            if cur == 0 {
                                break 0;
                            }
                            match rc.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                                Ok(_) => break h,
                                Err(next) => cur = next,
                            }
                        }
                    }
                    _ => 0,
                };
                Ok(Value::U64(upgraded))
            }

            MirIntrinsic::WeakStrongCount { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakStrongCount expects 1 argument".into()))?,
                    "Weak",
                )?;
                let rc = self
                    .shared_cells
                    .get(&h)
                    .map_or(0, |(c, _, _)| c.load(Ordering::Acquire));
                Ok(Value::U64(rc))
            }

            MirIntrinsic::WeakWeakCount { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakWeakCount expects 1 argument".into()))?,
                    "Weak",
                )?;
                let wc = self
                    .shared_cells
                    .get(&h)
                    .map_or(0, |(rc, wc, _)| {
                        let s = rc.load(Ordering::Acquire);
                        let w = wc.load(Ordering::Acquire);
                        if s > 0 { w.saturating_sub(1) } else { w }
                    });
                Ok(Value::U64(wc))
            }

            MirIntrinsic::WeakDrop { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("WeakDrop expects 1 argument".into()))?,
                    "Weak",
                )?;
                let Some((_, wc, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Weak<T> double-drop",
                        span,
                    ));
                };
                if wc.fetch_sub(1, Ordering::AcqRel) == 1 {
                    self.shared_cells.remove(&h);
                    self.free_count += 1;
                    self.drop_count += 1;
                }
                Ok(Value::Unit)
            }

            MirIntrinsic::FatPtrMake {
                fat_struct,
                vtable,
                data_ty,
                owned,
            } => {
                let val = args
                    .pop()
                    .ok_or_else(|| VmError::Runtime("FatPtrMake expects 1 argument".into()))?;
                let is_zst_nodrop = matches!(data_ty, Type::Struct(sid) if self.module.structs[sid.index()].fields.is_empty())
                    && self.module.vtables.get(vtable.index()).is_some_and(|v| v.drop_fn.is_none());
                let data_id = if owned && is_zst_nodrop {
                    0
                } else if owned {
                    let hid = self.next_heap_id;
                    self.next_heap_id += 1;
                    self.record_alloc(layout::allocation_width(self.module, &data_ty));
                    self.heap_cells.insert(hid, val);
                    self.fat_cell_vtables.insert(hid, vtable);
                    hid
                } else {
                    let target = match val {
                        Value::Ref(rt) => rt,
                        _ => {
                            return Err(VmError::Runtime(
                                "borrowed dyn FatPtrMake expects a Ref operand".into(),
                            ));
                        }
                    };
                    let rid = self.next_fat_ref_id;
                    self.next_fat_ref_id += 1;
                    self.borrowed_fat_refs.insert(rid, target);
                    rid
                };
                Ok(Value::Struct {
                    id: fat_struct,
                    fields: vec![Value::U64(data_id), Value::U64(vtable.0 as u64)],
                })
            }

            MirIntrinsic::FatPtrCall {
                fat_struct,
                method_index,
                consumes,
            } => {
                if args.is_empty() {
                    return Err(VmError::Runtime("FatPtrCall expects fat pointer arg 0".into()));
                }
                let fat = args.remove(0);
                let (data_id, vt_id) = Self::extract_fat_pair(&fat)?;
                let owned = self
                    .module
                    .fat_ptr_structs
                    .get(&fat_struct)
                    .is_some_and(|d| d.owned);
                let vt = self
                    .module
                    .vtables
                    .get(vt_id as usize)
                    .ok_or_else(|| VmError::Runtime(format!("invalid vtable id {vt_id}")))?;
                let target_fid = *vt
                    .methods
                    .get(method_index as usize)
                    .ok_or_else(|| {
                        VmError::Runtime(format!(
                            "vtable {vt_id} missing method index {method_index}"
                        ))
                    })?;
                let wants_ref = matches!(
                    self.module.functions[target_fid.index()]
                        .locals
                        .first()
                        .map(|l| &l.ty),
                    Some(Type::Ref { .. })
                );
                let recv = if owned {
                    if data_id == 0 {
                        let empty_sid = match &vt.concrete_ty {
                            Type::Struct(sid)
                                if self.module.structs[sid.index()].fields.is_empty() =>
                            {
                                Some(*sid)
                            }
                            _ => None,
                        };
                        let Some(sid) = empty_sid else {
                            return Err(self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall null pointer on non-empty owned object",
                                span,
                            ));
                        };
                        if wants_ref {
                            Value::Ref(RefTarget::Heap {
                                alloc_id: 0,
                                steps: Vec::new(),
                            })
                        } else {
                            Value::Struct {
                                id: sid,
                                fields: Vec::new(),
                            }
                        }
                    } else {
                        if let Some(&actual_vt) = self.fat_cell_vtables.get(&data_id) {
                            if actual_vt.0 as u64 != vt_id {
                                return Err(self.record_trap(
                                    TrapCode::InvalidEnumTag,
                                    TrapOperandKind::None,
                                    data_id,
                                    vt_id,
                                    "FatPtrCall vtable mismatch on owned object",
                                    span,
                                ));
                            }
                        } else {
                            return Err(self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall on dropped owned object",
                                span,
                            ));
                        }
                        if wants_ref {
                            if !self.heap_cells.contains_key(&data_id) {
                                return Err(self.record_trap(
                                    TrapCode::StaleHandle,
                                    TrapOperandKind::None,
                                    data_id,
                                    vt_id,
                                    "FatPtrCall on dropped owned object",
                                    span,
                                ));
                            }
                            Value::Ref(RefTarget::Heap {
                                alloc_id: data_id,
                                steps: Vec::new(),
                            })
                        } else {
                            self.heap_cells.get(&data_id).cloned().ok_or_else(|| {
                                self.record_trap(
                                    TrapCode::StaleHandle,
                                    TrapOperandKind::None,
                                    data_id,
                                    vt_id,
                                    "FatPtrCall on dropped owned object",
                                    span,
                                )
                            })?
                        }
                    }
                } else {
                    let rt = self
                        .borrowed_fat_refs
                        .get(&data_id)
                        .cloned()
                        .ok_or_else(|| {
                            self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall on expired borrowed object",
                                span,
                            )
                        })?;
                    if wants_ref {
                        Value::Ref(rt)
                    } else {
                        self.read_ref_target(&rt, span)?
                    }
                };
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(recv);
                call_args.extend(args);
                let ret = self.run_nested_call(target_fid, call_args, span, caps, tracer)?;
                if consumes {
                    self.drop_fat_object(data_id, vt_id, owned, wants_ref, span, caps, tracer)?;
                }
                Ok(ret)
            }

            MirIntrinsic::FatPtrDrop { fat_struct } => {
                let fat = args
                    .first()
                    .ok_or_else(|| VmError::Runtime("FatPtrDrop expects 1 argument".into()))?;
                let (data_id, vt_id) = Self::extract_fat_pair(fat)?;
                let owned = self
                    .module
                    .fat_ptr_structs
                    .get(&fat_struct)
                    .is_some_and(|d| d.owned);
                self.drop_fat_object(data_id, vt_id, owned, true, span, caps, tracer)?;
                Ok(Value::Unit)
            }

            MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
                self.exec_extern_call_intrinsic(extern_id, &ext_modes, args, span)
            }

            MirIntrinsic::OnceGet { id, init_fn, .. } => {
                if let Some(&hid) = self.once_cells.get(&id) {
                    return if ret_is_ref {
                        Ok(Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }))
                    } else {
                        self.heap_cells
                            .get(&hid)
                            .cloned()
                            .ok_or_else(|| VmError::Runtime("missing @once cell storage".into()))
                    };
                }
                if !self.once_initializing.insert(id) {
                    return Err(self.record_trap(
                        TrapCode::Panic,
                        TrapOperandKind::None,
                        u64::from(id),
                        0,
                        "re-entrant @once initialization",
                        span,
                    ));
                }
                let res = self.run_nested_call(init_fn, Vec::new(), span, caps, tracer);
                self.once_initializing.remove(&id);
                let val = res?;
                let hid = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(hid, val.clone());
                self.once_cells.insert(id, hid);
                if ret_is_ref {
                    Ok(Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }))
                } else {
                    Ok(val)
                }
            }

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
    }
}
