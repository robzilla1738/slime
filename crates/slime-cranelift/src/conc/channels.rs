use super::*;
use crate::layout::{collection_slots, type_contains_table, CollectionHandle};
use crate::shadow::{RegionKind, RetireReason};
use slime_mir::MirIntrinsic;

fn chan_send_elem_ty(module: &Module, fid: u32) -> Option<slime_mir::Type> {
    match module.functions.get(fid as usize)?.intrinsic.as_ref()? {
        MirIntrinsic::ChanSend { elem_ty }
        | MirIntrinsic::ChanTrySendOwned { elem_ty }
        | MirIntrinsic::ChanSendWait { elem_ty } => Some(elem_ty.clone()),
        _ => None,
    }
}

/// Detaches any owned collection trees reachable from `bytes` out of the sender's host maps
/// so channel transfers move ownership across worker `JitHostState`s without stale handles.
pub(super) fn detach_chan_item(host: &mut JitHostState, elem_ty_fid: u32, bytes: Vec<u8>) -> Result<ChanItem, u32> {
    if elem_ty_fid == u32::MAX {
        return Ok(ChanItem { bytes, transfer: None });
    }
    let Some(elem_ty) = chan_send_elem_ty(&host.module, elem_ty_fid) else {
        return Err(TrapCode::Panic as u32);
    };
    detach_owned_item(host, elem_ty, bytes, true)
}

/// Handle slots keep their memory reservation while idle. A channel, in
/// contrast, transfers the charge from sender to receiving host.
pub(super) fn detach_owned_item(host: &mut JitHostState, elem_ty: slime_mir::Type, bytes: Vec<u8>, transfer_charge: bool) -> Result<ChanItem, u32> {
    if let Err(code) = host.flush_table_borrows(None) {
        return Err(code as u32);
    }
    let mut root_slots = Vec::new();
    collection_slots(&host.module, &elem_ty, 0, &mut root_slots);
    let mut pending = Vec::new();
    for slot in &root_slots {
        if let Err(code) = slot.collect(&bytes, &mut pending) {
            return Err(code as u32);
        }
    }
    let mut entries = HashMap::new();
    while let Some(handle) = pending.pop() {
        match handle {
            CollectionHandle::Table(0) | CollectionHandle::Columns(0) => continue,
            h if entries.contains_key(&h) => continue,
            CollectionHandle::Table(id) => {
                if let Some(buf) = host.buffers.remove(&id) {
                    let st = buf.verify_canary(&mut host.shadow, &host.module);
                    if st != 0 {
                        return Err(st);
                    }
                    if let Err(code) = buf.owned_handles(&host.module, 0..buf.len, &mut pending) {
                        return Err(code as u32);
                    }
                    if transfer_charge { host.memory_budget.release(buf.charged_bytes); }
                    host.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                    host.drop_pending_for(id, None);
                    entries.insert(handle, DetachedCollection::Buffer(buf));
                } else if let Some(tbl) = host.tables.remove(&id) {
                    if transfer_charge { host.memory_budget.release(tbl.charged_bytes); }
                    host.drop_pending_for(id, None);
                    entries.insert(handle, DetachedCollection::Table(tbl));
                } else {
                    return Err(TrapCode::StaleHandle as u32);
                }
            }
            CollectionHandle::Columns(id) => {
                let Some(mut cols) = host.columns.remove(&id) else {
                    return Err(TrapCode::StaleHandle as u32);
                };
                if transfer_charge { host.memory_budget.release(cols.charged_bytes); }
                let st = cols.invalidate_bufs(&mut host.shadow, &host.module, RetireReason::Freed);
                if st != 0 {
                    return Err(st);
                }
                entries.insert(handle, DetachedCollection::Columns(cols));
            }
        }
    }
    if entries.is_empty() {
        return Ok(ChanItem { bytes, transfer: None });
    }
    Ok(ChanItem {
        bytes,
        transfer: Some(Box::new(ChanTransfer { elem_ty, entries })),
    })
}

/// Re-attaches detached collections under fresh handles in the receiving host and writes ABI bytes.
pub(super) fn attach_chan_item(host: &mut JitHostState, mut item: ChanItem, dst_ptr: *mut u8, elem_sz: u32) -> u32 {
    attach_owned_item(host, &mut item, dst_ptr, elem_sz, true)
}

pub(super) fn attach_owned_item(host: &mut JitHostState, item: &mut ChanItem, dst_ptr: *mut u8, elem_sz: u32, transfer_charge: bool) -> u32 {
    if let Some(tr) = item.transfer.take() {
        let mut remap = HashMap::with_capacity(tr.entries.len());
        for &key in tr.entries.keys() {
            let new_id = match key {
                CollectionHandle::Table(_) => {
                    let id = host.next_table_handle;
                    host.next_table_handle += 1;
                    id
                }
                CollectionHandle::Columns(_) => {
                    let id = host.next_columns_handle;
                    host.next_columns_handle += 1;
                    id
                }
            };
            remap.insert(key, new_id);
        }
        let mut root_slots = Vec::new();
        collection_slots(&host.module, &tr.elem_ty, 0, &mut root_slots);
        for slot in &root_slots {
            if let Err(code) = slot.rewrite(&mut item.bytes, &remap) {
                return code as u32;
            }
        }
        for (old_key, entry) in tr.entries {
            let new_id = remap[&old_key];
            match entry {
                DetachedCollection::Buffer(mut buf) => {
                    if buf.len > 0 && type_contains_table(&host.module, &buf.elem) {
                        let mut slots = Vec::new();
                        collection_slots(&host.module, &buf.elem, 0, &mut slots);
                        let stride = buf.stride;
                        let count = buf.len as usize;
                        let data = buf.data.as_bytes_mut();
                        for i in 0..count {
                            let row = &mut data[i * stride..(i + 1) * stride];
                            for slot in &slots {
                                if let Err(code) = slot.rewrite(row, &remap) {
                                    return code as u32;
                                }
                            }
                        }
                    }
                    let charged = if host.memory_budget.is_active() { buf.charged_bytes } else { 0 };
                    if transfer_charge && charged > 0 {
                        if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, charged) {
                            return code as u32;
                        }
                    }
                    if transfer_charge { buf.charged_bytes = charged; }
                    let used = buf.len as usize * buf.stride;
                    let guard_id = buf.data.guard_id();
                    let base = buf.data.as_mut_ptr() as usize;
                    let (sid, epoch) = host.shadow.register_heap(
                        guard_id,
                        base,
                        used,
                        RegionKind::BufferData,
                        true,
                        true,
                    );
                    buf.shadow_id = sid;
                    buf.shadow_epoch = epoch;
                    host.buffers.insert(new_id, buf);
                }
                DetachedCollection::Table(mut tbl) => {
                    let charged = if host.memory_budget.is_active() { tbl.charged_bytes } else { 0 };
                    if transfer_charge && charged > 0 {
                        if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, charged) {
                            return code as u32;
                        }
                    }
                    if transfer_charge { tbl.charged_bytes = charged; }
                    tbl.instance.arena_id = new_id as u32;
                    host.tables.insert(new_id, tbl);
                }
                DetachedCollection::Columns(mut cols) => {
                    let charged = if host.memory_budget.is_active() { cols.charged_bytes } else { 0 };
                    if transfer_charge && charged > 0 {
                        if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, charged) {
                            return code as u32;
                        }
                    }
                    if transfer_charge { cols.charged_bytes = charged; }
                    host.columns.insert(new_id, cols);
                }
            }
        }
    }
    let n = (elem_sz as usize).min(item.bytes.len());
    if n > 0 && with_bytes_mut(dst_ptr, n, |dst| dst.copy_from_slice(&item.bytes[..n])).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}

pub(crate) extern "C" fn rt_chan_new(ctx: *mut JitContext, cap: u64, elem_sz: u32, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let timers = pool.timer_hooks();
        let ch = Chan::with_runtime_and_timers(
            cap.max(1) as usize,
            "mir_chan",
            wake,
            None,
            None,
            timers,
        );
        let id = host.sync.alloc_id();
        host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (ch, notify));
        host.record_alloc(cap.saturating_mul(u64::from(elem_sz)));
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_new_rendezvous(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let timers = pool.timer_hooks();
        let ch = Chan::rendezvous_with_runtime("mir_chan_rdv", wake, None, None, Some(timers));
        let id = host.sync.alloc_id();
        host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (ch, notify));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_send(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    elem_ty_fid: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let Some(bytes) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        let item = match detach_chan_item(host, elem_ty_fid, bytes) {
            Ok(it) => it,
            Err(code) => return code,
        };
        let ok = matches!(ch.try_send(item), Ok(true));
        if ok {
            notify.notify();
        }
        if write_raw_u8(out, u8::from(ok)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_try_send_owned(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    elem_ty_fid: u32,
    rej_ptr: *mut u8,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(bytes) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        if host.task_cancelled() {
            let n = (elem_sz as usize).min(bytes.len());
            if n > 0 && with_bytes_mut(rej_ptr, n, |dst| dst.copy_from_slice(&bytes[..n])).is_none() {
                return TrapCode::Panic as u32;
            }
            return if write_raw_u32(out, (-1i32) as u32) { 0 } else { TrapCode::Panic as u32 };
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let item = match detach_chan_item(host, elem_ty_fid, bytes) {
            Ok(it) => it,
            Err(code) => return code,
        };
        let (code, rejected) = match ch.try_send_owned(item) {
            SendOwnedResult::Ok => {
                notify.notify();
                (1i32, None)
            }
            SendOwnedResult::Full(v) => (0i32, Some(v)),
            SendOwnedResult::Closed(v) => (-1i32, Some(v)),
        };
        if let Some(rej) = rejected {
            let rc = attach_chan_item(host, rej, rej_ptr, elem_sz);
            if rc != 0 {
                return rc;
            }
        }
        if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_recv(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        match ch.try_recv() {
            Ok(Some(item)) => {
                let rc = attach_chan_item(host, item, dst_ptr, elem_sz);
                if rc != 0 {
                    return rc;
                }
                notify.notify();
                if write_raw_u8(out, 1) { 0 } else { TrapCode::Panic as u32 }
            }
            _ => {
                if write_raw_u8(out, 0) { 0 } else { TrapCode::Panic as u32 }
            }
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_try_recv(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let code = match ch.try_recv() {
            Ok(Some(item)) => {
                let rc = attach_chan_item(host, item, dst_ptr, elem_sz);
                if rc != 0 {
                    return rc;
                }
                notify.notify();
                1u32
            }
            Ok(None) => 0u32,
            Err(_) => (-1i32) as u32,
        };
        if write_raw_u32(out, code) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn poll_stream_ready(ctx: *mut JitContext, stream: u64) -> Result<bool, u32> {
    let poll_res = with_host_mut(ctx, |host| {
        host.caps_slot.call_provider(|caps| {
            caps.call(
                "Net",
                "tcpstream_poll_ready",
                &[
                    slime_vm::Value::U64(stream),
                    slime_vm::Value::U32(1 | 8),
                    slime_vm::Value::U64(0),
                ],
            )
        })
    });
    match poll_res {
        Some(Some(Ok(slime_vm::Value::Enum { variant: 0, payload, .. }))) => Ok(matches!(
            payload.first(),
            Some(slime_vm::Value::U32(ev)) if *ev != 0
        )),
        Some(Some(Ok(slime_vm::Value::Enum { variant: 1, payload, .. }))) => match payload.first() {
            Some(slime_vm::Value::U32(3)) => Err(TrapCode::MissingCapability as u32),
            Some(slime_vm::Value::U32(16)) => Err(TrapCode::StaleHandle as u32),
            _ => Ok(false),
        },
        Some(Some(Err(code))) => Err(code as u32),
        Some(None) | None => Err(TrapCode::MissingCapability as u32),
        _ => Ok(false),
    }
}

fn read_u64_ref(ptr: *const u8) -> Result<u64, u32> {
    with_bytes(ptr, 8, |b| {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(b);
        u64::from_le_bytes(arr)
    })
    .ok_or(TrapCode::Panic as u32)
}

fn read_net_wait_args(
    ctx: *mut JitContext,
    conns_ref_ptr: *const u8,
    out_ready_ref_ptr: *const u8,
    chan_handle: u64,
) -> Result<(ChanEntry, Vec<u64>), u32> {
    let conns_h = read_u64_ref(conns_ref_ptr)?;
    let _ready_h = read_u64_ref(out_ready_ref_ptr)?;
    let Some((entry, stream_handles)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&chan_handle).cloned();
        let mut hs = Vec::new();
        if let Some(buf) = host.read_buffer(conns_h) {
            let bytes = buf.data.as_bytes();
            hs.reserve(buf.len as usize);
            for i in 0..(buf.len as usize) {
                let off = i * 8;
                if off + 8 <= bytes.len() {
                    let mut arr = [0u8; 8];
                    arr.copy_from_slice(&bytes[off..off + 8]);
                    hs.push(u64::from_le_bytes(arr));
                }
            }
        }
        (entry, hs)
    }) else {
        return Err(TrapCode::Panic as u32);
    };
    let Some(entry) = entry else {
        return Err(TrapCode::StaleHandle as u32);
    };
    Ok((entry, stream_handles))
}

fn try_recv_net_chan(
    ctx: *mut JitContext,
    ch: &Arc<Chan<ChanItem>>,
    notify: &Arc<WaitNotify>,
    chan_open: &mut bool,
    out_msg: *mut u8,
    elem_sz: u32,
) -> Result<bool, u32> {
    if !*chan_open {
        return Ok(false);
    }
    match ch.recv_state() {
        RecvState::Item(item) => {
            let rc = with_host_mut(ctx, |host| attach_chan_item(host, item, out_msg, elem_sz))
                .unwrap_or(TrapCode::Panic as u32);
            if rc != 0 {
                return Err(rc);
            }
            notify.notify();
            Ok(true)
        }
        RecvState::Empty => Ok(false),
        RecvState::Closed => {
            *chan_open = false;
            Ok(false)
        }
    }
}

fn try_accept_net_listener(
    ctx: *mut JitContext,
    listener: u64,
    out_stream: *mut u8,
) -> Result<bool, u32> {
    if listener == 0 {
        return Ok(false);
    }
    let acc_res = with_host_mut(ctx, |host| {
        host.caps_slot.call_provider(|caps| {
            caps.call(
                "Net",
                "tcplistener_accept",
                &[slime_vm::Value::U64(listener), slime_vm::Value::U64(0)],
            )
        })
    });
    match acc_res {
        Some(Some(Ok(slime_vm::Value::Enum { variant: 0, payload, .. }))) => {
            if let Some(slime_vm::Value::Tuple(items)) = payload.first() {
                if let Some(slime_vm::Value::U64(sh)) = items.first() {
                    return if write_raw_u64(out_stream, *sh) {
                        Ok(true)
                    } else {
                        Err(TrapCode::Panic as u32)
                    };
                }
            }
            Ok(false)
        }
        Some(Some(Ok(slime_vm::Value::Enum { variant: 1, payload, .. }))) => {
            if let Some(slime_vm::Value::U32(code)) = payload.first() {
                if *code == 3 {
                    return Err(TrapCode::MissingCapability as u32);
                }
                if *code == 16 {
                    return Err(TrapCode::StaleHandle as u32);
                }
            }
            Ok(false)
        }
        Some(Some(Err(code))) => Err(code as u32),
        Some(None) | None => Err(TrapCode::MissingCapability as u32),
        _ => Ok(false),
    }
}

fn probe_net_streams(
    ctx: *mut JitContext,
    stream_handles: &[u64],
    ready_hint: &mut Option<Vec<u64>>,
    force_probe: &mut bool,
    has_plan: bool,
    deadline_ns: u64,
) -> Result<Vec<u64>, u32> {
    if !has_plan {
        *ready_hint = None;
    }
    let mut ready = Vec::new();
    if let Some(tags) = ready_hint.take() {
        for tag in tags {
            if tag == 0 {
                continue;
            }
            let idx = (tag - 1) as usize;
            if idx >= stream_handles.len() {
                continue;
            }
            if poll_stream_ready(ctx, stream_handles[idx])? {
                ready.push(idx as u64);
            }
        }
    } else if *force_probe || !has_plan || deadline_ns == 0 {
        *force_probe = false;
        for (idx, &sh) in stream_handles.iter().enumerate() {
            if poll_stream_ready(ctx, sh)? {
                ready.push(idx as u64);
            }
        }
    }
    Ok(ready)
}

fn push_net_ready_indices(
    ctx: *mut JitContext,
    out_ready_ref_ptr: *const u8,
    ready: Vec<u64>,
) -> u32 {
    let ready_h = match read_u64_ref(out_ready_ref_ptr) {
        Ok(h) => h,
        Err(code) => return code,
    };
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let Some(buf) = host.buffers.get_mut(&ready_h) else {
            return TrapCode::StaleHandle as u32;
        };
        let mut h_out = [0u8; 12];
        for idx in ready {
            let b = idx.to_le_bytes();
            if let Err(code) = buf.push(b.as_ptr(), 8, h_out.as_mut_ptr(), &mut host.shadow, &module) {
                return code;
            }
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

/// Owned non-blocking network wait state kept inside a suspended `CoroFrame`.
/// Dropping it unregisters the poller wait, channel wake watch, and retry timer.
pub(crate) struct PendingNetWait {
    ch: Arc<Chan<ChanItem>>,
    notify: Arc<WaitNotify>,
    tid: TaskId,
    watching: bool,
    chan_open: bool,
    stream_handles: Vec<u64>,
    ready_hint: Option<Vec<u64>>,
    force_probe: bool,
    #[cfg(unix)]
    poller_wait: Option<WaitHandle>,
    timer: Option<(u64, slime_tasks::sync::TimerCancelFn)>,
}

impl PendingNetWait {
    fn ensure_watching(&mut self) {
        if !self.watching {
            self.notify.watch_net(self.tid);
            self.watching = true;
        }
    }

    fn cancel_timer(&mut self) {
        if let Some((id, cancel)) = self.timer.take() {
            cancel(id);
        }
    }
}

impl Drop for PendingNetWait {
    fn drop(&mut self) {
        self.cancel_timer();
        #[cfg(unix)]
        if let Some(handle) = self.poller_wait.take() {
            handle.unregister();
        }
        if self.watching {
            self.notify.unwatch_net(self.tid);
            self.watching = false;
        }
    }
}

fn finish_coro_net(
    ctx: *mut JitContext,
    wait_slot: Option<&TaskWaitSlot>,
    out_kind: *mut u8,
    kind: Option<u32>,
    err: u32,
) -> u32 {
    if let Some(slot) = wait_slot {
        slot.end();
    }
    let _ = with_host_mut(ctx, |host| {
        if let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) {
            frame.state = 0;
        }
    });
    if let Some(k) = kind {
        if write_raw_u32(out_kind, k) { 0 } else { TrapCode::Panic as u32 }
    } else {
        err
    }
}

/// Non-blocking stackless poll for `MirIntrinsic::NetWait`.
#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn rt_coro_poll_net_wait(
    ctx: *mut JitContext,
    listener: u64,
    conns_ref_ptr: *const u8,
    chan_handle: u64,
    deadline_ns: u64,
    out_stream: *mut u8,
    out_ready_ref_ptr: *const u8,
    out_msg: *mut u8,
    elem_sz: u32,
    state_id: u32,
    out_kind: *mut u8,
) -> u32 {
    let Some((existing, tid, wait_slot)) = with_host_mut(ctx, |host| {
        let existing = host
            .coro_exec
            .as_mut()
            .and_then(|ex| ex.cur_frame.as_mut())
            .and_then(|f| f.wait.take());
        let tid = host.task_id();
        let wait_slot = host.wait_slot_for(tid);
        (existing, tid, wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };

    let is_resume = existing.is_some();
    let mut pending = match existing {
        Some(super::coro::PendingWait::Net(p)) => p,
        Some(_) => return TrapCode::Panic as u32,
        None => {
            let ((ch, notify), stream_handles) =
                match read_net_wait_args(ctx, conns_ref_ptr, out_ready_ref_ptr, chan_handle) {
                    Ok(v) => v,
                    Err(code) => return code,
                };
            Box::new(PendingNetWait {
                ch,
                notify,
                tid,
                watching: false,
                chan_open: true,
                stream_handles,
                ready_hint: None,
                force_probe: false,
                #[cfg(unix)]
                poller_wait: None,
                timer: None,
            })
        }
    };

    let is_cancelled = || with_host_mut(ctx, |host| host.task_cancelled()).unwrap_or(true);
    if is_resume {
        if is_cancelled() {
            return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
        }
        #[cfg(unix)]
        if let Some(outcome) = pending.poller_wait.as_ref().and_then(WaitHandle::take_result) {
            pending.poller_wait = None;
            match outcome {
                WaitOutcome::Ready(tags) => pending.ready_hint = Some(tags),
                WaitOutcome::TimedOut => {
                    return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(3), 0);
                }
                WaitOutcome::Cancelled => {
                    return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
                }
                WaitOutcome::Woken => pending.force_probe = true,
            }
        }
        pending.cancel_timer();
    }

    loop {
        match try_recv_net_chan(ctx, &pending.ch, &pending.notify, &mut pending.chan_open, out_msg, elem_sz) {
            Ok(true) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(2), 0),
            Ok(false) => {}
            Err(code) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, code),
        }
        if is_cancelled() {
            return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
        }
        match try_accept_net_listener(ctx, listener, out_stream) {
            Ok(true) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(0), 0),
            Ok(false) => {}
            Err(code) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, code),
        }
        #[cfg(not(unix))]
        let plan: Option<()> = None;
        #[cfg(unix)]
        let plan = if deadline_ns != 0 {
            with_host_mut(ctx, |host| {
                let plan = host.network_wait_plan(listener, &pending.stream_handles)?;
                host.sync.net_poller()?;
                Some(plan)
            })
            .flatten()
        } else {
            None
        };
        let ready = match probe_net_streams(
            ctx,
            &pending.stream_handles,
            &mut pending.ready_hint,
            &mut pending.force_probe,
            plan.is_some(),
            deadline_ns,
        ) {
            Ok(r) => r,
            Err(code) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, code),
        };
        if !ready.is_empty() {
            let push_rc = push_net_ready_indices(ctx, out_ready_ref_ptr, ready);
            if push_rc != 0 {
                return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, push_rc);
            }
            return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(1), 0);
        }
        let now = monotonic_now_ns();
        if deadline_ns == 0 || (plan.is_none() && deadline_ns != u64::MAX && now >= deadline_ns) {
            return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(3), 0);
        }

        let mut registered = false;
        #[cfg(unix)]
        if let Some(plan) = plan {
            pending.ensure_watching();
            if pending.poller_wait.is_none() {
                let handle = with_host_mut(ctx, |host| {
                    host.sync.net_poller().map(|poller| poller.start_task(plan, deadline_ns, tid))
                })
                .flatten();
                if let Some(wh) = handle {
                    pending.poller_wait = Some(wh);
                    // Re-check channel, cancellation, and immediate readiness after arming.
                    match try_recv_net_chan(ctx, &pending.ch, &pending.notify, &mut pending.chan_open, out_msg, elem_sz) {
                        Ok(true) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(2), 0),
                        Ok(false) => {}
                        Err(code) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, code),
                    }
                    if is_cancelled() {
                        return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
                    }
                    if let Some(outcome) = pending.poller_wait.as_ref().and_then(WaitHandle::take_result) {
                        pending.poller_wait = None;
                        match outcome {
                            WaitOutcome::Ready(tags) => {
                                pending.ready_hint = Some(tags);
                                continue;
                            }
                            WaitOutcome::TimedOut => {
                                return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(3), 0);
                            }
                            WaitOutcome::Cancelled => {
                                return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
                            }
                            WaitOutcome::Woken => continue,
                        }
                    }
                    registered = true;
                } else {
                    pending.force_probe = true;
                }
            } else {
                registered = true;
            }
        }
        if !registered {
            pending.ensure_watching();
            pending.cancel_timer();
            let retry_at = deadline_ns.min(now.saturating_add(500_000));
            let timer = with_host_mut(ctx, |host| {
                let pool = host.sync.pool();
                let wake = pool.wake_callback();
                let hooks = pool.timer_hooks();
                let id = (hooks.register)(retry_at, Arc::new(move |_| wake(tid)));
                (id, hooks.cancel)
            });
            pending.timer = timer;
            match try_recv_net_chan(ctx, &pending.ch, &pending.notify, &mut pending.chan_open, out_msg, elem_sz) {
                Ok(true) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, Some(2), 0),
                Ok(false) => {}
                Err(code) => return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, code),
            }
            if is_cancelled() {
                return finish_coro_net(ctx, wait_slot.as_deref(), out_kind, None, TrapCode::Panic as u32);
            }
        }

        if let Some(slot) = &wait_slot {
            slot.begin(
                &format!("Net.wait(chan #{chan_handle}, {} streams)", pending.stream_handles.len()),
                deadline_ns != u64::MAX,
                true,
            );
        }
        let _ = with_host_mut(ctx, |host| {
            if let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) {
                frame.state = state_id;
                frame.wait = Some(super::coro::PendingWait::Net(pending));
            }
        });
        return super::coro::CORO_PENDING;
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn rt_net_wait(
    ctx: *mut JitContext,
    listener: u64,
    conns_ref_ptr: *const u8,
    chan_handle: u64,
    deadline_ns: u64,
    out_stream: *mut u8,
    out_ready_ref_ptr: *const u8,
    out_msg: *mut u8,
    elem_sz: u32,
    out_kind: *mut u8,
) -> u32 {
    let ((ch, notify), stream_handles) =
        match read_net_wait_args(ctx, conns_ref_ptr, out_ready_ref_ptr, chan_handle) {
            Ok(v) => v,
            Err(code) => return code,
        };
    let has_fiber = with_host_mut(ctx, |host| host.parking_fiber().is_some()).unwrap_or(false);
    let tid = with_host_mut(ctx, |host| host.task_id()).unwrap_or(TaskId(0));
    let _watch = if has_fiber {
        notify.watch_net(tid);
        Some(NetWatchGuard { notify: Arc::clone(&notify), task: tid })
    } else {
        None
    };
    let mut chan_open = true;
    let mut ready_hint: Option<Vec<u64>> = None;
    let mut force_probe = false;
    loop {
        match try_recv_net_chan(ctx, &ch, &notify, &mut chan_open, out_msg, elem_sz) {
            Ok(true) => return if write_raw_u32(out_kind, 2) { 0 } else { TrapCode::Panic as u32 },
            Ok(false) => {}
            Err(code) => return code,
        }
        match try_accept_net_listener(ctx, listener, out_stream) {
            Ok(true) => return if write_raw_u32(out_kind, 0) { 0 } else { TrapCode::Panic as u32 },
            Ok(false) => {}
            Err(code) => return code,
        }
        // Other hosts expose no Unix descriptors and use timed provider probes.
        #[cfg(not(unix))]
        let plan: Option<()> = None;
        #[cfg(unix)]
        let plan = if deadline_ns != 0 {
            with_host_mut(ctx, |host| {
                let plan = host.network_wait_plan(listener, &stream_handles)?;
                host.sync.net_poller()?;
                Some(plan)
            })
            .flatten()
        } else {
            None
        };
        let ready = match probe_net_streams(
            ctx,
            &stream_handles,
            &mut ready_hint,
            &mut force_probe,
            plan.is_some(),
            deadline_ns,
        ) {
            Ok(r) => r,
            Err(code) => return code,
        };
        if !ready.is_empty() {
            let push_rc = push_net_ready_indices(ctx, out_ready_ref_ptr, ready);
            if push_rc != 0 {
                return push_rc;
            }
            return if write_raw_u32(out_kind, 1) { 0 } else { TrapCode::Panic as u32 };
        }
        let now = monotonic_now_ns();
        if deadline_ns == 0 || (plan.is_none() && deadline_ns != u64::MAX && now >= deadline_ns) {
            return if write_raw_u32(out_kind, 3) { 0 } else { TrapCode::Panic as u32 };
        }
        #[cfg(unix)]
        if let Some(plan) = plan {
            if has_fiber {
                let parked = with_host_mut(ctx, |host| host.park_net(plan, deadline_ns));
                if let Some(Some(outcome)) = parked {
                    match outcome {
                        WaitOutcome::Cancelled => return TrapCode::Panic as u32,
                        WaitOutcome::TimedOut => {
                            return if write_raw_u32(out_kind, 3) {
                                0
                            } else {
                                TrapCode::Panic as u32
                            };
                        }
                        WaitOutcome::Ready(tags) => {
                            ready_hint = Some(tags);
                            continue;
                        }
                        WaitOutcome::Woken => continue,
                    }
                }
                force_probe = true;
            } else {
                let guard = with_host_mut(ctx, |host| {
                    let poller = host.sync.net_poller()?;
                    Some(BlockingNetGuard::new(poller, plan, deadline_ns, Arc::clone(&notify)))
                })
                .flatten();
                if let Some(guard) = guard {
                    // Re-check the channel once the guard is registered so a
                    // message sent between the first check and registration
                    // cannot be lost.
                    match try_recv_net_chan(ctx, &ch, &notify, &mut chan_open, out_msg, elem_sz) {
                        Ok(true) => return if write_raw_u32(out_kind, 2) { 0 } else { TrapCode::Panic as u32 },
                        Ok(false) => {}
                        Err(code) => return code,
                    }
                    match guard.wait() {
                        WaitOutcome::Cancelled => return TrapCode::Panic as u32,
                        WaitOutcome::TimedOut => {
                            return if write_raw_u32(out_kind, 3) {
                                0
                            } else {
                                TrapCode::Panic as u32
                            };
                        }
                        WaitOutcome::Ready(tags) => {
                            ready_hint = Some(tags);
                            continue;
                        }
                        WaitOutcome::Woken => continue,
                    }
                }
                force_probe = true;
            }
        }
        let retry_at = deadline_ns.min(now.saturating_add(500_000));
        if with_host_mut(ctx, |host| host.wait_for_net(retry_at)) != Some(true) {
            return TrapCode::Panic as u32;
        }
    }
}

pub(crate) extern "C" fn rt_chan_recv_state(
    ctx: *mut JitContext,
    handle: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        let code = match ch.recv_state() {
            RecvState::Item(item) => {
                let rc = attach_chan_item(host, item, dst_ptr, elem_sz);
                if rc != 0 {
                    return rc;
                }
                notify.notify();
                1u32
            }
            RecvState::Empty => 0u32,
            RecvState::Closed => (-1i32) as u32,
        };
        if write_raw_u32(out, code) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_recv_wait(
    ctx: *mut JitContext,
    handle: u64,
    deadline_ns: u64,
    dst_ptr: *mut u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    let Some((entry, fiber, tid, scope_failure, wait_slot)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        let wait_slot = host.wait_slot_for(tid);
        (entry, fiber, tid, host.scope_failure.clone(), wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
    let wait_label = format!("Chan.recv_wait(chan #{handle})");
    let code = loop {
        let seen = if fiber.is_some() { 0 } else { notify.gen() };
        let now = monotonic_now_ns();
        let cancelled = is_cancelled();
        let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
        match ch.poll_recv_wait(tid, dl, now, cancelled) {
            RecvWaitState::Item(item) => {
                let rc = with_host_mut(ctx, |host| attach_chan_item(host, item, dst_ptr, elem_sz))
                    .unwrap_or(TrapCode::Panic as u32);
                if rc != 0 {
                    return rc;
                }
                notify.notify();
                break 1i32;
            }
            RecvWaitState::Closed => break -1i32,
            RecvWaitState::TimedOut => break -2i32,
            RecvWaitState::Cancelled => break -3i32,
            RecvWaitState::Pending => {
                if let Some(ref f) = fiber {
                    yield_slot_wait(f, wait_slot.as_deref(), &wait_label, deadline_ns != u64::MAX, false);
                } else {
                    let rem_ns = deadline_ns.saturating_sub(monotonic_now_ns());
                    notify.wait_since(seen, Duration::from_nanos(rem_ns));
                }
            }
        }
    };
    if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
}

pub(crate) extern "C" fn rt_chan_send_wait(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    elem_ty_fid: u32,
    deadline_ns: u64,
    rej_ptr: *mut u8,
    out: *mut u8,
) -> u32 {
    let Some((entry, fiber, tid, scope_failure, item, wait_slot)) = with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let item = if entry.is_some() {
            with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec())
                .map(|bytes| detach_chan_item(host, elem_ty_fid, bytes))
        } else {
            None
        };
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        let wait_slot = host.wait_slot_for(tid);
        (entry, fiber, tid, host.scope_failure.clone(), item, wait_slot)
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
    let item = match item {
        Some(Ok(it)) => it,
        Some(Err(code)) => return code,
        None => return TrapCode::Panic as u32,
    };
    let is_cancelled = || {
        scope_failure.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled())
    };
    let wait_label = format!("Chan.send_wait(chan #{handle})");
    let seen0 = if fiber.is_some() { 0 } else { notify.gen() };
    let dl = (deadline_ns != u64::MAX).then_some(deadline_ns);
    let (code, rejected) = match ch.poll_send_wait(tid, item, dl, monotonic_now_ns(), is_cancelled()) {
        SendWaitState::Ok => {
            notify.notify();
            (1i32, None)
        }
        SendWaitState::Closed(v) => (-1i32, Some(v)),
        SendWaitState::TimedOut(v) => (-2i32, Some(v)),
        SendWaitState::Cancelled(v) => (-3i32, Some(v)),
        SendWaitState::Pending => {
            notify.notify();
            let mut last_seen = seen0;
            loop {
                if is_cancelled() {
                    if let Some(v) = ch.cancel_send_waiter(tid) {
                        break (-3i32, Some(v));
                    }
                    if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                        break match outcome {
                            SendWaitOutcome::Ok => (1i32, None),
                            SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                            SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                            SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                        };
                    }
                }
                if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                    break match outcome {
                        SendWaitOutcome::Ok => (1i32, None),
                        SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                        SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                        SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                    };
                }
                let now = monotonic_now_ns();
                if now >= deadline_ns {
                    ch.expire_waiters(now);
                    if let Some(outcome) = ch.take_send_wait_outcome(tid) {
                        break match outcome {
                            SendWaitOutcome::Ok => (1i32, None),
                            SendWaitOutcome::Closed(v) => (-1i32, Some(v)),
                            SendWaitOutcome::TimedOut(v) => (-2i32, Some(v)),
                            SendWaitOutcome::Cancelled(v) => (-3i32, Some(v)),
                        };
                    }
                    continue;
                }
                if let Some(ref f) = fiber {
                    yield_slot_wait(f, wait_slot.as_deref(), &wait_label, deadline_ns != u64::MAX, false);
                } else {
                    let rem_ns = deadline_ns.saturating_sub(now);
                    notify.wait_since(last_seen, Duration::from_nanos(rem_ns));
                    last_seen = notify.gen();
                }
            }
        }
    };
    if let Some(rej) = rejected {
        let rc = with_host_mut(ctx, |host| attach_chan_item(host, rej, rej_ptr, elem_sz))
            .unwrap_or(TrapCode::Panic as u32);
        if rc != 0 {
            return rc;
        }
    }
    if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
}

/// One selection owns its channel snapshots, rotation and wake registrations.
/// No pointer into the original handle array survives a yield.
pub(crate) struct SelectWait {
    entries: Vec<Option<ChanEntry>>,
    start: usize,
    deadline: Option<u64>,
    timer: Option<(u64, slime_tasks::sync::TimerCancelFn)>,
    task: Option<TaskId>,
    blocking: Option<(u64, Arc<slime_tasks::SelectNotify>)>,
}

impl SelectWait {
    pub(super) fn new(
        host: &JitHostState,
        chans_ptr: *const u8,
        count: u64,
        deadline_ns: u64,
        task: Option<TaskId>,
    ) -> Result<Self, u32> {
        static NEXT_START: AtomicU64 = AtomicU64::new(0);
        let len = usize::try_from(count).ok().and_then(|n| n.checked_mul(8))
            .ok_or(TrapCode::Panic as u32)?;
        let entries = with_bytes(chans_ptr, len, |bytes| {
            let map = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner());
            bytes.as_chunks::<8>().0.iter().map(|&arr| {
                let h = u64::from_ne_bytes(arr);
                if h == 0 {
                    Ok(None)
                } else {
                    map.get(&h).cloned().map(Some).ok_or(TrapCode::StaleHandle as u32)
                }
            }).collect::<Result<Vec<_>, u32>>()
        }).ok_or(TrapCode::Panic as u32)??;
        let start = if entries.is_empty() { 0 } else {
            NEXT_START.fetch_add(1, Ordering::Relaxed) as usize % entries.len()
        };
        let deadline = (deadline_ns != u64::MAX).then_some(deadline_ns);
        let mut wait = Self { entries, start, deadline, task, timer: None, blocking: None };
        // Subscribe before the first readiness check to avoid missed wakes.
        if let Some(tid) = task {
            for (_, notify) in wait.entries.iter().flatten() {
                notify.watch_net(tid);
            }
            if let Some(dl) = deadline {
                let pool = host.sync.pool();
                let wake = pool.wake_callback();
                let hooks = pool.timer_hooks();
                let id = (hooks.register)(dl, Arc::new(move |_| wake(tid)));
                wait.timer = Some((id, hooks.cancel));
            }
        } else {
            let token = slime_tasks::compose::next_select_token();
            let notify = slime_tasks::SelectNotify::new();
            for (ch, _) in wait.entries.iter().flatten() {
                ch.attach_select_waiter(token, Arc::clone(&notify));
            }
            wait.blocking = Some((token, notify));
        }
        Ok(wait)
    }

    pub(super) fn poll(&self, cancelled: bool) -> Option<i32> {
        let mut open = false;
        for off in 0..self.entries.len() {
            let idx = (self.start + off) % self.entries.len();
            let Some((ch, _)) = &self.entries[idx] else { continue };
            let st = ch.stats();
            if st.len > 0 || st.send_waiters > 0 || st.closed {
                return Some(idx as i32);
            }
            open = true;
        }
        if !open {
            Some(-1)
        } else if cancelled {
            Some(-3)
        } else if self.deadline.is_some_and(|d| monotonic_now_ns() >= d) {
            Some(-2)
        } else {
            None
        }
    }
}

impl Drop for SelectWait {
    fn drop(&mut self) {
        if let Some((id, cancel)) = self.timer.take() {
            cancel(id);
        }
        for (ch, notify) in self.entries.iter().flatten() {
            if let Some(tid) = self.task {
                notify.unwatch_net(tid);
            }
            if let Some((token, _)) = &self.blocking {
                ch.detach_select_waiter(*token);
            }
        }
    }
}

pub(crate) extern "C" fn rt_chan_select_wait(
    ctx: *mut JitContext,
    chans_ptr: *const u8,
    count: u64,
    deadline_ns: u64,
    out: *mut u8,
) -> u32 {
    let (wait, fiber, signal, slot) = match with_host_mut(ctx, |host| {
        let fiber = host.parking_fiber().cloned();
        let tid = host.task_id();
        let wait = SelectWait::new(host, chans_ptr, count, deadline_ns, fiber.as_ref().map(|_| tid))?;
        Ok((wait, fiber, host.scope_failure.clone(), host.wait_slot_for(tid)))
    }) {
        Some(Ok(v)) => v,
        Some(Err(code)) => return code,
        None => return TrapCode::Panic as u32,
    };
    let label = format!("select({count} chans)");
    let code = loop {
        let seen = wait.blocking.as_ref().map_or(0, |(_, sn)| sn.version());
        let cancelled = signal.as_ref().is_some_and(|s| s.load(Ordering::Acquire) != 0)
            || fiber.as_ref().is_some_and(|f| f.is_cancelled());
        if let Some(code) = wait.poll(cancelled) {
            break code;
        }
        if let Some(f) = &fiber {
            yield_slot_wait(f, slot.as_deref(), &label, wait.deadline.is_some(), false);
        } else if let Some((_, sn)) = &wait.blocking {
            let _ = sn.wait_since(seen, wait.deadline);
        }
    };
    if write_raw_u32(out, code as u32) { 0 } else { TrapCode::Panic as u32 }
}

pub(crate) extern "C" fn rt_chan_close(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, notify)) = entry else { return TrapCode::StaleHandle as u32 };
        ch.close(None);
        notify.notify();
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_stat(ctx: *mut JitContext, handle: u64, field: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let entry = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).cloned();
        let Some((ch, _)) = entry else { return TrapCode::StaleHandle as u32 };
        let st = ch.stats();
        let val = match field {
            0 => st.len as u64,
            1 => st.cap as u64,
            2 => u64::from(st.closed),
            3 => st.send_waiters as u64,
            4 => st.recv_waiters as u64,
            _ => return TrapCode::Panic as u32,
        };
        if write_raw_u64(out, val) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_chan_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let Some((_, notify)) = host.sync.chans.lock().unwrap_or_else(|e| e.into_inner()).remove(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        notify.notify();
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
