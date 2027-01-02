use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

use crate::conc::parked::ParkRequest;

impl<'m> Vm<'m> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_conc_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        args: Vec<Value>,
        dst: Option<&Place>,
        next: BlockId,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Result<Value, ParkRequest>, VmError> {
        match intr {
            MirIntrinsic::HandleSlot { op, tag } => {
                let key = arg_u64(&args, 0, "HandleSlot")?;
                let Some(Value::Ref(rt)) = args.get(1) else {
                    return Err(VmError::Runtime("handle exchange requires a slot".into()));
                };
                Ok(Ok(Value::U64(self.handle_exchange(op, tag, key, rt, span)?)))
            }
            MirIntrinsic::AtomicU64New => {
                let init = arg_u64(&args, 0, "AtomicU64New")?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(8);
                self.atomic_u64s.insert(id, Arc::new(AtomicU64::new(init)));
                Ok(Ok(Value::U64(id)))
            }

            MirIntrinsic::AtomicU64Load => {
                let h = arg_u64(&args, 0, "AtomicU64Load")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Ok(Value::U64(a.load(Ordering::SeqCst))))
            }

            MirIntrinsic::AtomicU64Store => {
                let h = arg_u64(&args, 0, "AtomicU64Store")?;
                let v = arg_u64(&args, 1, "AtomicU64Store")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                a.store(v, Ordering::SeqCst);
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::AtomicU64FetchAdd => {
                let h = arg_u64(&args, 0, "AtomicU64FetchAdd")?;
                let d = arg_u64(&args, 1, "AtomicU64FetchAdd")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Ok(Value::U64(a.fetch_add(d, Ordering::SeqCst))))
            }

            MirIntrinsic::AtomicU64CompareExchange => {
                let h = arg_u64(&args, 0, "AtomicU64CompareExchange")?;
                let exp = arg_u64(&args, 1, "AtomicU64CompareExchange")?;
                let new_v = arg_u64(&args, 2, "AtomicU64CompareExchange")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                let prev = match a.compare_exchange(exp, new_v, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(p) | Err(p) => p,
                };
                Ok(Ok(Value::U64(prev)))
            }

            MirIntrinsic::AtomicU64Drop => {
                let h = arg_u64(&args, 0, "AtomicU64Drop")?;
                if self.atomic_u64s.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::AtomicBoolNew => {
                let Some(Value::Bool(init)) = args.first() else {
                    return Err(VmError::Runtime("AtomicBoolNew expects bool".into()));
                };
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(1);
                self.atomic_bools.insert(id, Arc::new(AtomicBool::new(*init)));
                Ok(Ok(Value::U64(id)))
            }

            MirIntrinsic::AtomicBoolLoad => {
                let h = arg_u64(&args, 0, "AtomicBoolLoad")?;
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Ok(Value::Bool(a.load(Ordering::SeqCst))))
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
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::AtomicBoolSwap => {
                let h = arg_u64(&args, 0, "AtomicBoolSwap")?;
                let Some(Value::Bool(v)) = args.get(1) else {
                    return Err(VmError::Runtime("AtomicBoolSwap expects bool".into()));
                };
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Ok(Value::Bool(a.swap(*v, Ordering::SeqCst))))
            }

            MirIntrinsic::AtomicBoolDrop => {
                let h = arg_u64(&args, 0, "AtomicBoolDrop")?;
                if self.atomic_bools.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::ChanNew { elem_ty } => {
                let cap = arg_u64(&args, 0, "ChanNew")?.max(1) as usize;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc((cap as u64).saturating_mul(layout::allocation_width(self.module, &elem_ty)));
                self.chans.insert(
                    id,
                    VmChan {
                        cap,
                        closed: false,
                        buf: VecDeque::with_capacity(cap.min(64)),
                        recv_waiters: VecDeque::new(),
                        send_waiters: VecDeque::new(),
                    },
                );
                Ok(Ok(Value::U64(id)))
            }

            MirIntrinsic::ChanNewRendezvous { .. } => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(0);
                self.chans.insert(
                    id,
                    VmChan {
                        cap: 0,
                        closed: false,
                        buf: VecDeque::new(),
                        recv_waiters: VecDeque::new(),
                        send_waiters: VecDeque::new(),
                    },
                );
                Ok(Ok(Value::U64(id)))
            }

            MirIntrinsic::ChanSend { .. } => {
                let h = arg_u64(&args, 0, "ChanSend")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanSend expects item".into()))?;
                if !self.chans.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                }
                if self.chans[&h].closed {
                    return Ok(Ok(Value::Bool(false)));
                }
                if self.try_handoff_chan_recv(h, &item) {
                    return Ok(Ok(Value::Bool(true)));
                }
                let ch = self.chans.get_mut(&h).expect("chan");
                if ch.buf.len() >= ch.cap {
                    return Ok(Ok(Value::Bool(false)));
                }
                ch.buf.push_back(item);
                self.notify_chan_activity(h);
                Ok(Ok(Value::Bool(true)))
            }

            MirIntrinsic::ChanTrySendOwned { .. } => {
                let h = arg_u64(&args, 0, "ChanTrySendOwned")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanTrySendOwned expects item".into()))?;
                let Some(Value::Ref(rej_rt)) = args.get(2).cloned() else {
                    return Err(VmError::Runtime("ChanTrySendOwned expects &mut T out_rejected".into()));
                };
                if !self.chans.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                }
                if self.chans[&h].closed {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Ok(Value::I32(-1)));
                }
                if self.try_handoff_chan_recv(h, &item) {
                    return Ok(Ok(Value::I32(1)));
                }
                let full = {
                    let ch = self.chans.get_mut(&h).expect("chan");
                    if ch.buf.len() >= ch.cap {
                        true
                    } else {
                        ch.buf.push_back(item.clone());
                        false
                    }
                };
                if full {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Ok(Value::I32(0)));
                }
                self.notify_chan_activity(h);
                Ok(Ok(Value::I32(1)))
            }

            MirIntrinsic::ChanRecv { .. } => {
                let h = arg_u64(&args, 0, "ChanRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanRecv expects &mut T".into()));
                };
                let popped = match self.chans.get_mut(&h) {
                    Some(ch) => ch.buf.pop_front(),
                    None => return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span)),
                };
                if let Some(val) = popped {
                    self.promote_chan_sender(h);
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Ok(Value::Bool(true)))
                } else if let Some(val) = self.pop_rendezvous_sender(h) {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Ok(Value::Bool(true)))
                } else {
                    Ok(Ok(Value::Bool(false)))
                }
            }

            MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanRecvState { .. } => {
                let h = arg_u64(&args, 0, "ChanTryRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanTryRecv expects &mut T".into()));
                };
                let popped = match self.chans.get_mut(&h) {
                    Some(ch) => ch.buf.pop_front(),
                    None => return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span)),
                };
                if let Some(val) = popped {
                    self.promote_chan_sender(h);
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Ok(Value::I32(1)))
                } else if let Some(val) = self.pop_rendezvous_sender(h) {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Ok(Value::I32(1)))
                } else if self.chans[&h].closed {
                    Ok(Ok(Value::I32(-1)))
                } else {
                    Ok(Ok(Value::I32(0)))
                }
            }

            MirIntrinsic::ChanRecvWait { .. } => {
                let h = arg_u64(&args, 0, "ChanRecvWait")?;
                let deadline_ns = arg_u64(&args, 1, "ChanRecvWait")?;
                let Some(Value::Ref(out_ref)) = args.get(2).cloned() else {
                    return Err(VmError::Runtime("ChanRecvWait expects &mut T".into()));
                };
                Ok(Err(ParkRequest::ChanRecvWait {
                    chan: h,
                    deadline_ns,
                    out_ref,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::ChanSendWait { .. } => {
                let h = arg_u64(&args, 0, "ChanSendWait")?;
                let value = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanSendWait expects item".into()))?;
                let deadline_ns = arg_u64(&args, 2, "ChanSendWait")?;
                let Some(Value::Ref(rej_ref)) = args.get(3).cloned() else {
                    return Err(VmError::Runtime("ChanSendWait expects &mut T out_rejected".into()));
                };
                Ok(Err(ParkRequest::ChanSendWait {
                    chan: h,
                    value,
                    deadline_ns,
                    rej_ref,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::ChanSelectWait => {
                let Some(Value::Ref(chans_ref)) = args.first() else {
                    return Err(VmError::Runtime("ChanSelectWait expects &[u64; N]".into()));
                };
                let count = arg_u64(&args, 1, "ChanSelectWait")? as usize;
                let deadline_ns = arg_u64(&args, 2, "ChanSelectWait")?;
                let arr = self.read_ref_target(chans_ref, span)?;
                let mut chans = Vec::with_capacity(count);
                match arr {
                    Value::Array(elems) => {
                        for e in elems.into_iter().take(count) {
                            match e {
                                Value::U64(h) => chans.push(h),
                                _ => return Err(VmError::Runtime("ChanSelectWait channel slot must be u64".into())),
                            }
                        }
                    }
                    _ => return Err(VmError::Runtime("ChanSelectWait expects array reference".into())),
                }
                Ok(Err(ParkRequest::ChanSelectWait {
                    chans,
                    deadline_ns,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::NetWait { .. } => {
                let listener = arg_u64(&args, 0, "NetWait")?;
                let Some(Value::Ref(conns_rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &Vec<TcpStream>".into()));
                };
                let chan_h = arg_u64(&args, 2, "NetWait")?;
                let deadline_ns = arg_u64(&args, 3, "NetWait")?;
                let Some(Value::Ref(out_stream)) = args.get(4).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut u64".into()));
                };
                let Some(Value::Ref(out_ready)) = args.get(5).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut Vec<usize>".into()));
                };
                let Some(Value::Ref(out_msg)) = args.get(6).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut T".into()));
                };
                let conns_val = self.read_ref_target(&conns_rt, span)?;
                let mut streams = Vec::new();
                if let Value::Table(tbl) = conns_val {
                    for i in 0..tbl.len() {
                        if let Ok(Value::U64(sh)) = tbl.get_at(i) {
                            streams.push(sh);
                        }
                    }
                }
                Ok(Err(ParkRequest::NetWait {
                    listener,
                    streams,
                    chan: chan_h,
                    chan_open: chan_h != 0,
                    deadline_ns,
                    out_stream,
                    out_ready,
                    out_msg,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::ChanClose => {
                let h = arg_u64(&args, 0, "ChanClose")?;
                if !self.chans.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                }
                self.wake_chan_closed(h);
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::ChanStat => {
                let h = arg_u64(&args, 0, "ChanStat")?;
                let field = arg_u64(&args, 1, "ChanStat")?;
                let Some(ch) = self.chans.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                let val = match field {
                    0 => ch.buf.len() as u64,
                    1 => ch.cap as u64,
                    2 => u64::from(ch.closed),
                    3 => ch.send_waiters.len() as u64,
                    4 => ch.recv_waiters.len() as u64,
                    _ => return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, field, 0, "invalid ChanStat field", span)),
                };
                Ok(Ok(Value::U64(val)))
            }

            MirIntrinsic::ChanDrop => {
                let h = arg_u64(&args, 0, "ChanDrop")?;
                if self.chans.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::LockNew { elem_ty } => {
                let init = args.into_iter().next().ok_or_else(|| VmError::Runtime("LockNew expects init".into()))?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(layout::allocation_width(self.module, &elem_ty));
                self.locks.insert(
                    id,
                    VmLock {
                        locked: false,
                        owner: None,
                        value: init,
                        waiters: VecDeque::new(),
                    },
                );
                Ok(Ok(Value::U64(id)))
            }

            MirIntrinsic::LockAcquire => {
                let h = arg_u64(&args, 0, "LockAcquire")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                if let Some(poison) = self.poisoned_locks.get(&h).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, &poison.to_string(), span));
                }
                if self.locks[&h].locked && self.locks[&h].owner == Some(self.task_id) {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                }
                if !self.locks[&h].locked && self.locks[&h].waiters.is_empty() {
                    let lk = self.locks.get_mut(&h).expect("lock");
                    lk.locked = true;
                    lk.owner = Some(self.task_id);
                    self.push_lock_guard(crate::conc::parked::LockWithGuard::new(
                        h,
                        u64::MAX,
                        usize::MAX,
                        None,
                        slime_mir::BlockId(0),
                        span,
                    ));
                    return Ok(Ok(Value::Unit));
                }
                Ok(Err(ParkRequest::LockAcquire {
                    lock: h,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::LockRelease => {
                let h = arg_u64(&args, 0, "LockRelease")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                self.pop_lock_acquire_guard(h);
                self.release_lock_id(h);
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::LockWith { callback, .. } => {
                let h = arg_u64(&args, 0, "LockWith")?;
                let extra = arg_u64(&args, 1, "LockWith")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                if let Some(poison) = self.poisoned_locks.get(&h).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, &poison.to_string(), span));
                }
                if self.locks[&h].locked && self.locks[&h].owner == Some(self.task_id) {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                }
                if self.scheduler.is_some() {
                    return Ok(Err(ParkRequest::LockWith {
                        lock: h,
                        callback,
                        extra,
                        dst: dst.cloned(),
                        next,
                        span,
                    }));
                }
                // Even outside an existing scheduler, route through `ParkRequest::LockWith`
                // so a `Lock.with` callback can park on channels, timers, or sockets!
                Ok(Err(ParkRequest::LockWith {
                    lock: h,
                    callback,
                    extra,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::LockClone => {
                let h = arg_u64(&args, 0, "LockClone")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                let rc = self.lock_refcounts.entry(h).or_insert(1);
                *rc = rc.saturating_add(1);
                Ok(Ok(Value::U64(h)))
            }

            MirIntrinsic::LockRefCount => {
                let h = arg_u64(&args, 0, "LockRefCount")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                Ok(Ok(Value::U64(self.lock_refcounts.get(&h).copied().unwrap_or(1))))
            }

            MirIntrinsic::LockSet { drop_fn, .. } => {
                let h = arg_u64(&args, 0, "LockSet")?;
                let new_val = args.into_iter().nth(1).ok_or_else(|| VmError::Runtime("LockSet expects value".into()))?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                }
                if let Some(poison) = self.poisoned_locks.get(&h).cloned() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, &poison.to_string(), span));
                }
                if self.locks[&h].locked && self.locks[&h].owner == Some(self.task_id) {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                }
                let old_val = self.locks.get_mut(&h).map(|lk| std::mem::replace(&mut lk.value, new_val));
                if let (Some(df), Some(old)) = (drop_fn, old_val) {
                    let hid = self.next_heap_id;
                    self.next_heap_id += 1;
                    self.heap_cells.insert(hid, old);
                    let res = self.run_nested_call(
                        df,
                        vec![Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() })],
                        span,
                        caps,
                        tracer,
                    );
                    let _ = self.heap_cells.remove(&hid);
                    let _ = res?;
                }
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::LockDrop { drop_fn, .. } => {
                let h = arg_u64(&args, 0, "LockDrop")?;
                if !self.locks.contains_key(&h) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock double-drop", span));
                }
                let rc = self.lock_refcounts.entry(h).or_insert(1);
                if *rc > 1 {
                    *rc -= 1;
                    return Ok(Ok(Value::Unit));
                }
                self.lock_refcounts.remove(&h);
                let removed = self.locks.remove(&h);
                self.poisoned_locks.remove(&h);
                if let (Some(df), Some(lk)) = (drop_fn, removed) {
                    let hid = self.next_heap_id;
                    self.next_heap_id += 1;
                    self.heap_cells.insert(hid, lk.value);
                    let res = self.run_nested_call(
                        df,
                        vec![Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() })],
                        span,
                        caps,
                        tracer,
                    );
                    let _ = self.heap_cells.remove(&hid);
                    let _ = res?;
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                let ctx_arg = arg_u64(&args, 0, "TaskScopeRun")?;
                Ok(Err(ParkRequest::TaskScopeRun {
                    tasks,
                    on_cancel,
                    context: ctx_arg,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::TaskScopeNew => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.record_alloc(0);
                self.task_scopes.insert(id, VmTaskScope::default());
                Ok(Ok(Value::U64(id)))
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
                match args.get(2) {
                    Some(Value::Bool(false)) => entry.limit = Some(lim as usize),
                    Some(Value::Bool(true)) => entry.running_limit = Some(lim as usize),
                    _ => return Err(VmError::Runtime("TaskScopeSetLimit expects a running flag".into())),
                }
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::TaskScopeSetDeadline => {
                let sid = arg_u64(&args, 0, "TaskScopeSetDeadline")?;
                let dl = arg_u64(&args, 1, "TaskScopeSetDeadline")?;
                let Some(entry) = self.task_scopes.get_mut(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                };
                if entry.deadline_ns.is_some() {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, sid, 0, "TaskScope deadline already set", span));
                }
                entry.deadline_ns = Some(dl);
                if let Some(sc) = self.scheduler.as_mut().and_then(|s| s.scopes.get_mut(&sid)) {
                    sc.deadline_ns = entry.deadline_ns;
                }
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::TaskScopeCancel => {
                let sid = arg_u64(&args, 0, "TaskScopeCancel")?;
                if !self.task_scopes.contains_key(&sid) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                }
                if self.scheduler.is_some() {
                    self.cancel_scope_recursive(sid);
                }
                Ok(Ok(Value::Unit))
            }

            MirIntrinsic::TaskScopeStat => {
                let sid_arg = arg_u64(&args, 0, "TaskScopeStat")?;
                let field = arg_u64(&args, 1, "TaskScopeStat")?;
                let sid = if sid_arg != 0 {
                    if !self.task_scopes.contains_key(&sid_arg) {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid_arg, 0, "TaskScope closed", span));
                    }
                    sid_arg
                } else {
                    let Some(cur) = self
                        .scheduler
                        .as_ref()
                        .and_then(|s| s.tasks.get(&self.task_id))
                        .and_then(|t| t.scope_id)
                    else {
                        if field >= 8 {
                            return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, field, 0, "invalid TaskScopeStat field", span));
                        }
                        return Ok(Ok(Value::U64(0)));
                    };
                    cur
                };
                if field >= 8 {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, field, 0, "invalid TaskScopeStat field", span));
                }
                let entry = self.task_scopes.get(&sid);
                let val = if let Some(sched) = self.scheduler.as_ref() {
                    if let Some(sc) = sched.scopes.get(&sid) {
                        match field {
                            0 => sc.live as u64,
                            1 => sc
                                .child_tasks
                                .iter()
                                .filter(|cid| {
                                    sched.tasks.get(cid).is_some_and(|t| {
                                        !t.terminal && t.wait_kind != crate::ParkedWaitKind::None
                                    })
                                })
                                .count() as u64,
                            2 => sc.completed as u64,
                            3 => sc.cancelled_count as u64,
                            4 => u64::from(sc.cancelled),
                            5 => u64::from(sc.timed_out),
                            6 => sc.limit.or_else(|| entry.and_then(|e| e.limit)).unwrap_or(0) as u64,
                            _ => sc.deadline_ns.or_else(|| entry.and_then(|e| e.deadline_ns)).unwrap_or(0),
                        }
                    } else {
                        match field {
                            6 => entry.and_then(|e| e.limit).unwrap_or(0) as u64,
                            7 => entry.and_then(|e| e.deadline_ns).unwrap_or(0),
                            _ => 0,
                        }
                    }
                } else {
                    match field {
                        6 => entry.and_then(|e| e.limit).unwrap_or(0) as u64,
                        7 => entry.and_then(|e| e.deadline_ns).unwrap_or(0),
                        _ => 0,
                    }
                };
                Ok(Ok(Value::U64(val)))
            }

            MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                let sid = arg_u64(&args, 0, "TaskSpawn")?;
                let ctx_arg = arg_u64(&args, 1, "TaskSpawn")?;
                if !self.task_scopes.contains_key(&sid) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                }
                Ok(Err(ParkRequest::TaskSpawnSlot {
                    scope: sid,
                    task_fn,
                    on_cancel,
                    discard,
                    context: ctx_arg,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::TaskScopeJoin => {
                let sid = arg_u64(&args, 0, "TaskScopeJoin")?;
                if !self.task_scopes.contains_key(&sid) {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope double-join", span));
                }
                Ok(Err(ParkRequest::TaskScopeJoin {
                    scope: sid,
                    dst: dst.cloned(),
                    next,
                    span,
                }))
            }

            MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                let _threads = arg_u64(&args, 0, "ParForReduce")?;
                let len = arg_u64(&args, 1, "ParForReduce")? as usize;
                let raw_leaf = arg_u64(&args, 2, "ParForReduce")? as usize;
                let leaf = if raw_leaf > 0 { raw_leaf } else { len.div_ceil(256).max(1) };
                let identity = args.get(3).cloned().ok_or_else(|| VmError::Runtime("ParForReduce expects identity".into()))?;
                let user_ctx = arg_u64(&args, 4, "ParForReduce")?;
                if len == 0 {
                    return Ok(Ok(identity));
                }
                if self.try_fork_gpu(len, map_leaf, merge, user_ctx, span)?.is_some() {
                    return Ok(Ok(identity));
                }
                self.vm_par_reduce(0, len, leaf, &identity, map_leaf, merge, user_ctx, span, caps, tracer).map(Ok)
            }

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
    }
}
