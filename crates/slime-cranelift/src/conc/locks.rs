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
        host.alloc_count += 1;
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

    // Keep the ticket across suspension, never the Rust mutex protecting
    // the waiter queue. The callback runs in the caller's fiber and host.
    let Ok(mut data) = lock.with_owner(task, std::mem::take) else {
        return TrapCode::Panic as u32;
    };
    let ptr = data.as_mut_ptr() as usize;
    let region = with_host_mut(ctx, |host| {
        host.shadow.register_heap(None, ptr, data.len(), RegionKind::HostBuffer, true, true).0
    });
    let mut result = vec![0u8; ret_sz as usize];
    let status = call_dispatch(ctx, callback_fid, &[ptr as u64, extra], &mut result);
    if let Some(id) = region {
        with_host_mut(ctx, |host| host.shadow.retire_heap(id, RetireReason::ScopeExit));
    }
    let _ = lock.with_owner(task, |slot| *slot = data);
    let _ = with_host_mut(ctx, |host| host.pop_held_lock(handle));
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
    if !result.is_empty() && with_bytes_mut(out, result.len(), |dst| dst.copy_from_slice(&result)).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}

pub(crate) extern "C" fn rt_lock_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if !host.sync.lock_drop(handle) {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
