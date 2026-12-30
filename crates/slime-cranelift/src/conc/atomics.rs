use super::*;

pub(crate) extern "C" fn rt_atomic_u64_new(ctx: *mut JitContext, init: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        host.sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(AtomicU64::new(init)));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_u64_load(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u64(out, a.load(Ordering::SeqCst)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_u64_store(ctx: *mut JitContext, handle: u64, val: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        a.store(val, Ordering::SeqCst);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_u64_fetch_add(
    ctx: *mut JitContext,
    handle: u64,
    delta: u64,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u64(out, a.fetch_add(delta, Ordering::AcqRel)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_u64_cas(
    ctx: *mut JitContext,
    handle: u64,
    expected: u64,
    new_val: u64,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        let prev = match a.compare_exchange(expected, new_val, Ordering::AcqRel, Ordering::Acquire) {
            Ok(p) | Err(p) => p,
        };
        if write_raw_u64(out, prev) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_u64_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if host
            .sync
            .atomic_u64s
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
            .is_none()
        {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_bool_new(ctx: *mut JitContext, init: u32, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        host.sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(AtomicBool::new(init != 0)));
        host.alloc_count += 1;
        if write_raw_u64(out, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_bool_load(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if host.task_cancelled() {
            return TrapCode::Panic as u32;
        }
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        if write_raw_u8(out, u8::from(a.load(Ordering::SeqCst))) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_bool_store(ctx: *mut JitContext, handle: u64, val: u32) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        a.store(val != 0, Ordering::SeqCst);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_bool_swap(
    ctx: *mut JitContext,
    handle: u64,
    val: u32,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cell = host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        let Some(a) = cell else { return TrapCode::StaleHandle as u32 };
        let prev = a.swap(val != 0, Ordering::AcqRel);
        if write_raw_u8(out, u8::from(prev)) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_atomic_bool_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if host
            .sync
            .atomic_bools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
            .is_none()
        {
            return TrapCode::StaleHandle as u32;
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

