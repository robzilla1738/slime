//! Cranelift JIT runtime helpers for dynamic `OnceLock<T>`, refcounted `Lock<T>`, and `FatPtrClone`.

use std::sync::{Arc, Condvar, Mutex};

use slime_mir::{MirIntrinsic, TrapCode, Type, VtableId};

use crate::calls::rt::register_once_view;
use crate::conc::OnceReadLayer;
use crate::layout::type_size_abi;
use crate::shadow::{RegionKind, RetireReason};
use crate::trampoline::{
    call_dispatch, with_bytes, with_bytes_mut, with_host_mut, write_raw_u64, AlignedBuf, JitContext,
};

const DYN_ONCE_VIEW_BIT: u64 = 1u64 << 61;

pub(crate) enum DynOnceState {
    Empty,
    Initializing(std::thread::ThreadId),
    Ready(AlignedBuf, Option<Arc<OnceReadLayer>>),
}

pub(crate) struct DynOnceEntry {
    pub(crate) state: DynOnceState,
    pub(crate) refcount: u64,
    pub(crate) elem_ty: Type,
}

#[derive(Default)]
pub(crate) struct DynOnceRegistry {
    pub(crate) map: Mutex<std::collections::HashMap<u64, DynOnceEntry>>,
    pub(crate) cv: Condvar,
}

fn write_once_lock_out(buf: &AlignedBuf, out_ptr: *mut u8, byte_len: u32) -> u32 {
    if byte_len == u32::MAX {
        return if write_raw_u64(out_ptr, buf.as_bytes().as_ptr() as u64) {
            0
        } else {
            TrapCode::Panic as u32
        };
    }
    let n = byte_len as usize;
    if n == 0 {
        return 0;
    }
    if n > buf.as_bytes().len() {
        return TrapCode::Panic as u32;
    }
    if with_bytes_mut(out_ptr, n, |dst| dst.copy_from_slice(&buf.as_bytes()[..n])).is_some() {
        0
    } else {
        TrapCode::Panic as u32
    }
}

pub(crate) extern "C" fn rt_fat_clone(
    ctx: *mut JitContext,
    data_id: u64,
    vt_id: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let vt = VtableId(vt_id as u32);
        if !host.module.copy_env_vtables.contains(&vt) {
            return TrapCode::Panic as u32;
        }
        let new_id = if data_id == 0 {
            0
        } else {
            let Some((orig, _)) = host.fat_cells.get(&data_id) else {
                return TrapCode::StaleHandle as u32;
            };
            let n = orig.as_bytes().len();
            let mut copy = AlignedBuf::new_zeroed(n);
            if n > 0 {
                copy.as_bytes_mut()[..n].copy_from_slice(orig.as_bytes());
            }
            let id = host.next_fat_id;
            host.next_fat_id += 1;
            host.record_alloc(n as u64);
            let (sid, _) = host.shadow.register_heap(
                None,
                copy.as_mut_ptr() as usize,
                n,
                RegionKind::HeapCell,
                true,
                true,
            );
            host.fat_cells.insert(id, (copy, sid));
            id
        };
        let ok = with_bytes_mut(out_ptr, 16, |dst| {
            dst[0..8].copy_from_slice(&new_id.to_le_bytes());
            dst[8..16].copy_from_slice(&vt_id.to_le_bytes());
        });
        if ok.is_some() { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_new(
    ctx: *mut JitContext,
    stub_fid: u32,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let elem_ty = match host.module.functions.get(stub_fid as usize).and_then(|f| f.intrinsic.as_ref()) {
            Some(MirIntrinsic::OnceLockNew { elem_ty, .. }) => elem_ty.clone(),
            _ => return TrapCode::Panic as u32,
        };
        let sz = type_size_abi(&host.module, &elem_ty).unwrap_or(0);
        let id = host.sync.alloc_id();
        host.record_alloc(u64::from(sz));
        host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id,
            DynOnceEntry {
                state: DynOnceState::Empty,
                refcount: 1,
                elem_ty,
            },
        );
        if write_raw_u64(out_ptr, id) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_clone(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        entry.refcount = entry.refcount.saturating_add(1);
        drop(map);
        if write_raw_u64(out_ptr, handle) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_drop(
    ctx: *mut JitContext,
    handle: u64,
    drop_fid: u32,
) -> u32 {
    let removed = with_host_mut(ctx, |host| {
        let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&handle) else {
            return Err(TrapCode::StaleHandle as u32);
        };
        if entry.refcount > 1 {
            entry.refcount -= 1;
            return Ok(None);
        }
        let entry = map.remove(&handle).expect("once entry");
        host.free_count += 1;
        host.drop_count += 1;
        Ok(Some(entry))
    });
    let entry = match removed {
        Some(Ok(Some(e))) => e,
        Some(Ok(None)) => return 0,
        Some(Err(code)) => return code,
        None => return TrapCode::Panic as u32,
    };
    if let DynOnceState::Ready(mut buf, layer) = entry.state {
        if drop_fid != u32::MAX && layer.is_none() && !buf.as_bytes().is_empty() {
            let ptr = buf.as_mut_ptr() as usize;
            let len = buf.as_bytes().len();
            let region = with_host_mut(ctx, |host| {
                host.shadow.register_heap(None, ptr, len, RegionKind::HostBuffer, true, true).0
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
        drop(layer);
    }
    0
}

pub(crate) extern "C" fn rt_once_lock_is_init(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        let (is_ready, reg_outer, layer) = match &entry.state {
            DynOnceState::Ready(buf, layer) => (
                true,
                (!buf.as_bytes().is_empty()).then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len())),
                layer.clone(),
            ),
            _ => (false, None, None),
        };
        drop(map);
        if is_ready {
            register_once_view(host, DYN_ONCE_VIEW_BIT | handle, reg_outer, layer);
        }
        if with_bytes_mut(out_ptr, 1, |dst| dst[0] = u8::from(is_ready)).is_some() {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_begin(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let me = std::thread::current().id();
        let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let Some(entry) = map.get_mut(&handle) else {
                return TrapCode::StaleHandle as u32;
            };
            match &entry.state {
                DynOnceState::Ready(buf, layer) => {
                    let reg_outer = (!buf.as_bytes().is_empty())
                        .then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len()));
                    let layer = layer.clone();
                    drop(map);
                    register_once_view(host, DYN_ONCE_VIEW_BIT | handle, reg_outer, layer);
                    return if with_bytes_mut(out_ptr, 4, |dst| dst.copy_from_slice(&0u32.to_le_bytes())).is_some() {
                        0
                    } else {
                        TrapCode::Panic as u32
                    };
                }
                DynOnceState::Initializing(tid) => {
                    if *tid == me {
                        return TrapCode::Panic as u32;
                    }
                    map = host.sync.dyn_once.cv.wait(map).unwrap_or_else(|e| e.into_inner());
                }
                DynOnceState::Empty => {
                    entry.state = DynOnceState::Initializing(me);
                    drop(map);
                    host.initializing_once_locks.push(handle);
                    return if with_bytes_mut(out_ptr, 4, |dst| dst.copy_from_slice(&1u32.to_le_bytes())).is_some() {
                        0
                    } else {
                        TrapCode::Panic as u32
                    };
                }
            }
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_commit(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    src_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Some(pos) = host.initializing_once_locks.iter().rposition(|&h| h == handle) {
            host.initializing_once_locks.remove(pos);
        }
        let n = src_len as usize;
        let mut raw = vec![0u8; n];
        if n > 0 && with_bytes(src_ptr, n, |src| raw[..n].copy_from_slice(src)).is_none() {
            let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&handle) {
                entry.state = DynOnceState::Empty;
            }
            host.sync.dyn_once.cv.notify_all();
            return TrapCode::Panic as u32;
        }
        let elem_ty = {
            let map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&handle).map(|e| e.elem_ty.clone())
        };
        let Some(elem_ty) = elem_ty else {
            return TrapCode::StaleHandle as u32;
        };
        let (final_bytes, layer) = match crate::conc::snapshot_once_value(host, elem_ty, raw) {
            Ok(v) => v,
            Err(code) => {
                let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = map.get_mut(&handle) {
                    entry.state = DynOnceState::Empty;
                }
                host.sync.dyn_once.cv.notify_all();
                return code;
            }
        };
        let mut buf = AlignedBuf::new_zeroed(final_bytes.len());
        if !final_bytes.is_empty() {
            buf.as_bytes_mut()[..final_bytes.len()].copy_from_slice(&final_bytes);
        }
        let reg_outer = (!buf.as_bytes().is_empty())
            .then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len()));
        let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&handle) {
            entry.state = DynOnceState::Ready(buf, layer.clone());
        }
        host.sync.dyn_once.cv.notify_all();
        drop(map);
        register_once_view(host, DYN_ONCE_VIEW_BIT | handle, reg_outer, layer);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_abort(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        if let Some(pos) = host.initializing_once_locks.iter().rposition(|&h| h == handle) {
            host.initializing_once_locks.remove(pos);
        }
        let mut map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&handle) {
            if matches!(entry.state, DynOnceState::Initializing(_)) {
                entry.state = DynOnceState::Empty;
            }
        }
        host.sync.dyn_once.cv.notify_all();
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_lock_read(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
    byte_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let map = host.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        let DynOnceState::Ready(buf, layer) = &entry.state else {
            return TrapCode::Panic as u32;
        };
        let reg_outer = (byte_len == u32::MAX && !buf.as_bytes().is_empty())
            .then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len()));
        let layer = layer.clone();
        let status = write_once_lock_out(buf, out_ptr, byte_len);
        drop(map);
        register_once_view(host, DYN_ONCE_VIEW_BIT | handle, reg_outer, layer);
        status
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_lock_clone(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.sync.lock_entry(handle).is_err() {
            return TrapCode::StaleHandle as u32;
        }
        let mut rcs = host.sync.lock_refcounts.lock().unwrap_or_else(|e| e.into_inner());
        let rc = rcs.entry(handle).or_insert(1);
        *rc = rc.saturating_add(1);
        drop(rcs);
        if write_raw_u64(out_ptr, handle) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_lock_refcount(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if host.sync.lock_entry(handle).is_err() {
            return TrapCode::StaleHandle as u32;
        }
        let rc = host.sync.lock_refcounts.lock().unwrap_or_else(|e| e.into_inner()).get(&handle).copied().unwrap_or(1);
        if write_raw_u64(out_ptr, rc) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_lock_set(
    ctx: *mut JitContext,
    handle: u64,
    src_ptr: *const u8,
    elem_sz: u32,
    drop_fid: u32,
) -> u32 {
    let n = elem_sz as usize;
    let mut new_data = vec![0u8; n];
    if n > 0 && with_bytes(src_ptr, n, |src| new_data[..n].copy_from_slice(src)).is_none() {
        return TrapCode::Panic as u32;
    }
    let held = match with_host_mut(ctx, |host| host.lock_acquire(handle)) {
        Some(Ok(h)) => h,
        Some(Err(code)) => return code as u32,
        None => return TrapCode::Panic as u32,
    };
    let (lock, task) = held;
    let mut old_data = lock
        .with_owner(task, |slot| std::mem::replace(slot, new_data))
        .unwrap_or_default();
    let _ = with_host_mut(ctx, |host| host.pop_held_lock(handle));
    if lock.release(task).is_err() {
        return TrapCode::Panic as u32;
    }
    if drop_fid != u32::MAX && !old_data.is_empty() {
        let ptr = old_data.as_mut_ptr() as usize;
        let region = with_host_mut(ctx, |host| {
            host.shadow.register_heap(None, ptr, old_data.len(), RegionKind::HostBuffer, true, true).0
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
    0
}
