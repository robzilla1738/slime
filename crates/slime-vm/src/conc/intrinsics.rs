use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_conc_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        args: Vec<Value>,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        match intr {
            MirIntrinsic::AtomicU64New => {
                let init = arg_u64(&args, 0, "AtomicU64New")?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.atomic_u64s.insert(id, Arc::new(AtomicU64::new(init)));
                Ok(Value::U64(id))
            }

            MirIntrinsic::AtomicU64Load => {
                let h = arg_u64(&args, 0, "AtomicU64Load")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Value::U64(a.load(Ordering::SeqCst)))
            }

            MirIntrinsic::AtomicU64Store => {
                let h = arg_u64(&args, 0, "AtomicU64Store")?;
                let v = arg_u64(&args, 1, "AtomicU64Store")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                a.store(v, Ordering::SeqCst);
                Ok(Value::Unit)
            }

            MirIntrinsic::AtomicU64FetchAdd => {
                let h = arg_u64(&args, 0, "AtomicU64FetchAdd")?;
                let d = arg_u64(&args, 1, "AtomicU64FetchAdd")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Value::U64(a.fetch_add(d, Ordering::AcqRel)))
            }

            MirIntrinsic::AtomicU64CompareExchange => {
                let h = arg_u64(&args, 0, "AtomicU64CompareExchange")?;
                let exp = arg_u64(&args, 1, "AtomicU64CompareExchange")?;
                let new_v = arg_u64(&args, 2, "AtomicU64CompareExchange")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                let prev = match a.compare_exchange(exp, new_v, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(p) | Err(p) => p,
                };
                Ok(Value::U64(prev))
            }

            MirIntrinsic::AtomicU64Drop => {
                let h = arg_u64(&args, 0, "AtomicU64Drop")?;
                if self.atomic_u64s.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }

            MirIntrinsic::AtomicBoolNew => {
                let Some(Value::Bool(init)) = args.first() else {
                    return Err(VmError::Runtime("AtomicBoolNew expects bool".into()));
                };
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.atomic_bools.insert(id, Arc::new(AtomicBool::new(*init)));
                Ok(Value::U64(id))
            }

            MirIntrinsic::AtomicBoolLoad => {
                let h = arg_u64(&args, 0, "AtomicBoolLoad")?;
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Value::Bool(a.load(Ordering::SeqCst)))
            }

            MirIntrinsic::AtomicBoolStore => {
                let h = arg_u64(&args, 0, "AtomicBoolStore")?;
                let Some(Value::Bool(v)) = args.get(1) else {
                    return Err(VmError::Runtime("AtomicBoolStore expects bool".into()));
                };
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                a.store(*v, Ordering::SeqCst);
                Ok(Value::Unit)
            }

            MirIntrinsic::AtomicBoolSwap => {
                let h = arg_u64(&args, 0, "AtomicBoolSwap")?;
                let Some(Value::Bool(v)) = args.get(1) else {
                    return Err(VmError::Runtime("AtomicBoolSwap expects bool".into()));
                };
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Value::Bool(a.swap(*v, Ordering::AcqRel)))
            }

            MirIntrinsic::AtomicBoolDrop => {
                let h = arg_u64(&args, 0, "AtomicBoolDrop")?;
                if self.atomic_bools.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }

            MirIntrinsic::ChanNew { .. } => {
                let cap = arg_u64(&args, 0, "ChanNew")?.max(1) as usize;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.chans.insert(id, VmChan { cap, closed: false, buf: VecDeque::with_capacity(cap.min(64)) });
                Ok(Value::U64(id))
            }

            MirIntrinsic::ChanNewRendezvous { .. } => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.chans.insert(id, VmChan { cap: 0, closed: false, buf: VecDeque::new() });
                Ok(Value::U64(id))
            }

            MirIntrinsic::ChanSend { .. } => {
                let h = arg_u64(&args, 0, "ChanSend")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanSend expects item".into()))?;
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if ch.closed {
                    return Ok(Value::Bool(false));
                }
                if ch.buf.len() >= ch.cap {
                    return Ok(Value::Bool(false));
                }
                ch.buf.push_back(item);
                Ok(Value::Bool(true))
            }

            MirIntrinsic::ChanTrySendOwned { .. } => {
                let h = arg_u64(&args, 0, "ChanTrySendOwned")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanTrySendOwned expects item".into()))?;
                let Some(Value::Ref(rej_rt)) = args.get(2).cloned() else {
                    return Err(VmError::Runtime("ChanTrySendOwned expects &mut T out_rejected".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if ch.closed {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Value::I32(-1));
                }
                if ch.buf.len() >= ch.cap {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Value::I32(0));
                }
                ch.buf.push_back(item);
                Ok(Value::I32(1))
            }

            MirIntrinsic::ChanRecv { .. } => {
                let h = arg_u64(&args, 0, "ChanRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanRecv expects &mut T".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if let Some(val) = ch.buf.pop_front() {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Value::Bool(true))
                } else {
                    Ok(Value::Bool(false))
                }
            }

            MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanRecvState { .. } => {
                let h = arg_u64(&args, 0, "ChanTryRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanTryRecv expects &mut T".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if let Some(val) = ch.buf.pop_front() {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Value::I32(1))
                } else if ch.closed {
                    Ok(Value::I32(-1))
                } else {
                    Ok(Value::I32(0))
                }
            }

            MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSendWait { .. } => {
                Err(parked_task_error())
            }

            MirIntrinsic::NetWait { .. } => {
                let listener = arg_u64(&args, 0, "NetWait")?;
                let Some(Value::Ref(conns_rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &Vec<TcpStream>".into()));
                };
                let chan_h = arg_u64(&args, 2, "NetWait")?;
                let deadline_ns = arg_u64(&args, 3, "NetWait")?;
                let Some(Value::Ref(out_stream_rt)) = args.get(4).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut u64".into()));
                };
                let Some(Value::Ref(out_ready_rt)) = args.get(5).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut Vec<usize>".into()));
                };
                let Some(Value::Ref(out_msg_rt)) = args.get(6).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut T".into()));
                };
                let conns_val = self.read_ref_target(&conns_rt, span)?;
                let mut stream_handles = Vec::new();
                if let Value::Table(tbl) = conns_val {
                    for i in 0..tbl.len() {
                        if let Ok(Value::U64(sh)) = tbl.get_at(i) {
                            stream_handles.push(sh);
                        }
                    }
                }
                let mut chan_open = true;
                loop {
                    if chan_open {
                        let Some(ch) = self.chans.get_mut(&chan_h) else {
                            return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, chan_h, 0, "Chan dropped", span));
                        };
                        if let Some(val) = ch.buf.pop_front() {
                            self.write_ref_simple(&out_msg_rt, val, span)?;
                            return Ok(Value::U32(2));
                        }
                        if ch.closed {
                            chan_open = false;
                        }
                    }
                    if listener != 0 {
                        match caps.call_in_task(self.task_id, "Net", "tcplistener_accept", &[Value::U64(listener), Value::U64(0)]) {
                            Ok(Value::Enum { variant: 0, payload, .. }) => {
                                if let Some(Value::Tuple(items)) = payload.first() {
                                    if let Some(Value::U64(sh)) = items.first() {
                                        self.write_ref_simple(&out_stream_rt, Value::U64(*sh), span)?;
                                        return Ok(Value::U32(0));
                                    }
                                }
                            }
                            Ok(Value::Enum { variant: 1, payload, .. }) => {
                                if let Some(Value::U32(code)) = payload.first() {
                                    if *code == 3 {
                                        return Err(self.record_trap(TrapCode::MissingCapability, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                                    }
                                    if *code == 16 {
                                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, listener, 0, "listener closed", span));
                                    }
                                }
                            }
                            Err(code) => {
                                return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                            }
                            _ => {}
                        }
                    }
                    let mut ready = Vec::new();
                    for (i, &sh) in stream_handles.iter().enumerate() {
                        match caps.call_in_task(self.task_id, "Net", "tcpstream_poll_ready", &[Value::U64(sh), Value::U32(1 | 8), Value::U64(0)]) {
                            Ok(Value::Enum { variant: 0, payload, .. }) => {
                                if let Some(Value::U32(ev)) = payload.first() {
                                    if *ev != 0 {
                                        ready.push(i as u64);
                                    }
                                }
                            }
                            Err(code) => {
                                return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                            }
                            _ => {}
                        }
                    }
                    if !ready.is_empty() {
                        self.mutate_target(&out_ready_rt, span, |slot, steps| {
                            if steps.is_empty() {
                                if let Value::Table(ref mut tbl) = slot {
                                    for idx in ready {
                                        let _ = tbl.insert(Value::U64(idx));
                                    }
                                }
                                Ok(())
                            } else {
                                Err(VmError::Runtime("nested projection ref write unsupported in NetWait".into()))
                            }
                        })?;
                        return Ok(Value::U32(1));
                    }
                    if deadline_ns == 0 {
                        return Ok(Value::U32(3));
                    }
                    let now = match caps.call_in_task(self.task_id, "Clock", "now_ns", &[]) {
                        Ok(Value::U64(ns)) => ns,
                        _ => 0,
                    };
                    if deadline_ns != u64::MAX && now >= deadline_ns {
                        return Ok(Value::U32(3));
                    }
                    let sleep_dur = if deadline_ns == u64::MAX {
                        std::time::Duration::from_micros(500)
                    } else {
                        std::time::Duration::from_nanos((deadline_ns - now).min(500_000))
                    };
                    std::thread::sleep(sleep_dur);
                }
            }

            MirIntrinsic::ChanClose => {
                let h = arg_u64(&args, 0, "ChanClose")?;
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                ch.closed = true;
                Ok(Value::Unit)
            }

            MirIntrinsic::ChanDrop => {
                let h = arg_u64(&args, 0, "ChanDrop")?;
                if self.chans.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }

            MirIntrinsic::LockNew { .. } => {
                let init = args.into_iter().next().ok_or_else(|| VmError::Runtime("LockNew expects init".into()))?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.locks.insert(id, VmLock { locked: false, value: init });
                Ok(Value::U64(id))
            }

            MirIntrinsic::LockAcquire => {
                let h = arg_u64(&args, 0, "LockAcquire")?;
                let Some(lk) = self.locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                };
                if lk.locked {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                }
                lk.locked = true;
                Ok(Value::Unit)
            }

            MirIntrinsic::LockRelease => {
                let h = arg_u64(&args, 0, "LockRelease")?;
                let Some(lk) = self.locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                };
                lk.locked = false;
                Ok(Value::Unit)
            }

            MirIntrinsic::LockWith { callback, .. } => {
                let h = arg_u64(&args, 0, "LockWith")?;
                let extra = arg_u64(&args, 1, "LockWith")?;
                let val = {
                    let Some(lk) = self.locks.get_mut(&h) else {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                    };
                    if lk.locked {
                        return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                    }
                    lk.locked = true;
                    lk.value.clone()
                };
                let hid = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(hid, val);
                let res = self.run_nested_call(
                    callback,
                    vec![Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }), Value::U64(extra)],
                    span,
                    caps,
                    tracer,
                );
                let updated = self.heap_cells.remove(&hid);
                if let Some(lk) = self.locks.get_mut(&h) {
                    if let Some(u) = updated {
                        lk.value = u;
                    }
                    lk.locked = false;
                }
                res
            }

            MirIntrinsic::LockDrop => {
                let h = arg_u64(&args, 0, "LockDrop")?;
                if self.locks.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }

            MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                let ctx_arg = arg_u64(&args, 0, "TaskScopeRun")?;
                let items: Vec<(FuncId, Option<FuncId>, u64)> = tasks
                    .into_iter()
                    .enumerate()
                    .map(|(i, tf)| (tf, on_cancel.get(i).copied(), ctx_arg))
                    .collect();
                self.run_vm_task_items(&items, span, caps, tracer)
            }

            MirIntrinsic::TaskScopeNew => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.task_scopes.insert(id, VmTaskScope::default());
                Ok(Value::U64(id))
            }

            MirIntrinsic::TaskScopeSetLimit => {
                let sid = arg_u64(&args, 0, "TaskScopeSetLimit")?;
                let lim = arg_u64(&args, 1, "TaskScopeSetLimit")?;
                if lim == 0 {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, sid, 0, "tasks(max: ...) limit must be >= 1", span));
                }
                let Some(entry) = self.task_scopes.get_mut(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                };
                // The serial VM runs at most one child at a time. A running
                // permit never changes the number of admitted children.
                match args.get(2) {
                    Some(Value::Bool(false)) => entry.limit = Some(lim as usize),
                    Some(Value::Bool(true)) => {}
                    _ => return Err(VmError::Runtime("TaskScopeSetLimit expects a running flag".into())),
                }
                Ok(Value::Unit)
            }

            MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                let sid = arg_u64(&args, 0, "TaskSpawn")?;
                let ctx_arg = arg_u64(&args, 1, "TaskSpawn")?;
                let Some(mut scope) = self.task_scopes.remove(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                };
                if scope.limit.is_some_and(|limit| scope.ready.len() >= limit) {
                    self.run_ready_child(&mut scope, span, caps, tracer)?;
                }
                let tid = if scope.failed == 0 {
                    scope.admitted += 1;
                    scope.ready.push_back(PendingChild {
                        function: task_fn, on_cancel, discard, context: ctx_arg,
                    });
                    scope.admitted
                } else {
                    // Rejected: generated parent code still owns the context.
                    0
                };
                self.task_scopes.insert(sid, scope);
                Ok(Value::U64(tid))
            }

            MirIntrinsic::TaskScopeJoin => {
                let sid = arg_u64(&args, 0, "TaskScopeJoin")?;
                let Some(mut scope) = self.task_scopes.remove(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope double-join", span));
                };
                self.free_count += 1;
                while !scope.ready.is_empty() {
                    self.run_ready_child(&mut scope, span, caps, tracer)?;
                }
                Ok(Value::I32(scope.failed))
            }

            MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                let _threads = arg_u64(&args, 0, "ParForReduce")?;
                let len = arg_u64(&args, 1, "ParForReduce")? as usize;
                let raw_leaf = arg_u64(&args, 2, "ParForReduce")? as usize;
                let leaf = if raw_leaf > 0 { raw_leaf } else { len.div_ceil(256).max(1) };
                let identity = args.get(3).cloned().ok_or_else(|| VmError::Runtime("ParForReduce expects identity".into()))?;
                let user_ctx = arg_u64(&args, 4, "ParForReduce")?;
                if len == 0 {
                    return Ok(identity);
                }
                self.vm_par_reduce(0, len, leaf, &identity, map_leaf, merge, user_ctx, span, caps, tracer)
            }

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
    }
}
