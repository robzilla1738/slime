use super::*;

pub(crate) extern "C" fn rt_lock_new(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    elem_sz: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(data) = with_bytes(src_ptr, elem_sz as usize, |b| b.to_vec()) else {
            return TrapCode::Panic as u32;
        };
        let pool = host.sync.pool();
        let (notify, wake) = WaitNotify::for_pool(pool);
        let lock = Lock::new(data, "mir_lock", Some(wake), Some(pool.ctx().wait_graph()), None);
        let id = host.sync.alloc_id();
        host.sync.locks.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (lock, notify));
        host.record_alloc(u64::from(elem_sz));
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_lock_acquire(ctx: *mut JitContext, handle: u64) -> u32 {
    match with_host_mut(ctx, |host| host.lock_acquire(handle)) {
        Some(Ok(_)) => 0,
        Some(Err(code)) => code as u32,
        None => TrapCode::Panic as u32,
    }
}

pub(crate) extern "C" fn rt_lock_release(ctx: *mut JitContext, handle: u64) -> u32 {
    match with_host_mut(ctx, |host| host.lock_release(handle)) {
        Some(Ok(_)) => 0,
        Some(Err(code)) => code as u32,
        None => TrapCode::Panic as u32,
    }
}

pub(crate) extern "C" fn rt_lock_with(
    ctx: *mut JitContext,
    handle: u64,
    callback_fid: u32,
    extra: u64,
    ret_sz: u32,
    out: *mut u8,
) -> u32 {
    let (lock, task) = match with_host_mut(ctx, |host| host.lock_acquire(handle)) {
        Some(Ok(held)) => held,
        Some(Err(code)) => return code as u32,
        None => return TrapCode::Panic as u32,
    };

    let Some(mut lease) = CallbackLease::take(ctx, handle, lock, task) else {
        return TrapCode::Panic as u32;
    };
    let mut result = vec![0u8; ret_sz as usize];
    let status = call_dispatch(ctx, callback_fid, &[lease.pointer(), extra], &mut result);
    let status = lease.finish(ctx, status);
    if status != 0 { return status; }
    if !result.is_empty() && with_bytes_mut(out, result.len(), |dst| dst.copy_from_slice(&result)).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}

pub(crate) extern "C" fn rt_lock_drop(
    ctx: *mut JitContext,
    handle: u64,
    drop_fid: u32,
) -> u32 {
    let removed = with_host_mut(ctx, |host| {
        let entry = match host.sync.lock_drop(handle) {
            Err(code) => return Err(code as u32),
            Ok(None) => return Ok(None),
            Ok(Some(e)) => e,
        };
        host.free_count += 1;
        host.drop_count += 1;
        Ok(Some(entry))
    });
    let (lock, _) = match removed {
        Some(Ok(Some(e))) => e,
        Some(Ok(None)) => return 0,
        Some(Err(code)) => return code,
        None => return TrapCode::Panic as u32,
    };
    if drop_fid != u32::MAX {
        let mut data = with_host_mut(ctx, |host| {
            let task = host.task_id();
            if lock.poll_acquire(task) {
                lock.with_owner(task, std::mem::take).unwrap_or_default()
            } else {
                Vec::new()
            }
        })
        .unwrap_or_default();
        if !data.is_empty() {
            let ptr = data.as_mut_ptr() as usize;
            let region = with_host_mut(ctx, |host| {
                host.shadow.register_heap(None, ptr, data.len(), RegionKind::HostBuffer, true, true).0
            });
            let mut dummy = [0u8; 8];
            let st = call_dispatch(ctx, drop_fid, &[ptr as u64], &mut dummy);
            if let Some(reg) = region {
                let _ = with_host_mut(ctx, |host| host.shadow.retire_heap(reg, RetireReason::ScopeExit));
            }
            if st != 0 {
                return st;
            }
        }
    }
    0
}

/// The lock ticket protects this data, never a Rust mutex held across a callback.
/// Moving the Vec leaves its allocation stable, including while a child is parked.
pub(crate) struct CallbackLease {
    lock: SharedLock,
    handle: u64,
    task: TaskId,
    data: Vec<u8>,
    region: u64,
}

impl CallbackLease {
    fn take(ctx: *mut JitContext, handle: u64, lock: SharedLock, task: TaskId) -> Option<Self> {
        let mut data = lock.with_owner(task, std::mem::take).ok()?;
        let ptr = data.as_mut_ptr() as usize;
        let region = with_host_mut(ctx, |host| {
            host.shadow.register_heap(None, ptr, data.len(), RegionKind::HostBuffer, true, true).0
        })?;
        Some(Self { lock, handle, task, data, region })
    }

    fn pointer(&mut self) -> u64 {
        self.data.as_mut_ptr() as u64
    }

    fn finish(self, ctx: *mut JitContext, status: u32) -> u32 {
        let Self { lock, handle, task, data, region } = self;
        let _ = with_host_mut(ctx, |host| {
            host.shadow.retire_heap(region, RetireReason::ScopeExit);
            host.pop_held_lock(handle);
        });
        if lock.with_owner(task, |slot| *slot = data).is_err() {
            return TrapCode::Panic as u32;
        }
        if status != 0 {
            let cap = crate::trampoline::read_trap_capture(ctx);
            let _ = with_host_mut(ctx, |host| {
                host.sync
                    .poisoned_lock_spans
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(handle, cap.span);
            });
            let info = slime_tasks::LockPoisonInfo {
                lock_id: lock.id().0,
                poisoned_by_task: task,
                trap_code: status,
                source_file: String::new(),
                source_line: 0,
                message: format!(
                    "callback trapped with code {status} (at file#{} offset {})",
                    cap.span.file, cap.span.start
                ),
            };
            let _ = lock.release_poisoned(task, info);
            return status;
        }
        if lock.release(task).is_err() {
            return TrapCode::Panic as u32;
        }
        0
    }
}

pub(crate) extern "C" fn rt_coro_poll_lock_with(
    ctx: *mut JitContext,
    handle: u64,
    callback: u32,
    extra: u64,
    state: u32,
    out: *mut u8,
) -> u32 {
    use super::coro::{rt_coro_call_child, rt_coro_poll_lock, PendingWait, CORO_PENDING};
    let pending = with_host_mut(ctx, |host| {
        let frame = host.coro_exec.as_mut()?.cur_frame.as_mut()?;
        Some(frame.wait.take())
    }).flatten();
    let mut lease = match pending {
        Some(Some(PendingWait::Callback(lease))) if lease.handle == handle => lease,
        Some(None) => {
            let status = rt_coro_poll_lock(ctx, handle, state);
            if status != 0 { return status; }
            let Some((lock, task)) = with_host_mut(ctx, |host| {
                Some((host.sync.lock_entry(handle).ok()?.0, host.task_id()))
            }).flatten() else { return TrapCode::StaleHandle as u32; };
            let Some(lease) = CallbackLease::take(ctx, handle, lock, task) else {
                return TrapCode::Panic as u32;
            };
            Box::new(lease)
        }
        _ => return TrapCode::Panic as u32,
    };
    let args = [lease.pointer(), extra];
    let status = rt_coro_call_child(ctx, callback, args.as_ptr(), out, state);
    if status != CORO_PENDING {
        return lease.finish(ctx, status);
    }
    with_host_mut(ctx, |host| {
        let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) else {
            return TrapCode::Panic as u32;
        };
        frame.wait = Some(PendingWait::Callback(lease));
        CORO_PENDING
    }).unwrap_or(TrapCode::Panic as u32)
}
