//! Ownership transfer for disjoint `par for` write slices across worker `JitHostState`s.
//!
//! Zero `unsafe` code lives in this module; all raw slice element reads and
//! handle rewrites go through [`crate::trampoline::with_bytes`] and
//! [`crate::trampoline::with_bytes_mut`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Mutex;

use slime_mir::{compute_struct_layout, LayoutRule, MirIntrinsic, ParIndexBase, TrapCode, Type};
use slime_vm::value::CollectionId;

use crate::iter::buffer::Buffer;
use crate::iter::columns::HostColumns;
use crate::layout::{
    array_elem_stride, collection_slots, type_contains_table, CollectionHandle, CollectionSlot,
};
use crate::limits::charge_host_memory;
use crate::runtime::{HostTable, JitHostState, RowHandles};
use crate::shadow::{RegionKind, RetireReason};
use crate::trampoline::{with_bytes, with_bytes_mut};

struct ParWriteSlice {
    ptr: usize,
    len: usize,
    stride: usize,
    slots: Vec<CollectionSlot>,
}

pub(super) struct ParWritePlan {
    slices: Vec<ParWriteSlice>,
    index_base: u64,
    signed_i32: bool,
}

impl ParWritePlan {
    fn slice_index(&self, raw: usize, slice_len: usize) -> Option<usize> {
        let idx = if self.signed_i32 {
            let v = (raw as u64).wrapping_add(self.index_base) as i32;
            if v < 0 {
                return None;
            }
            v as usize
        } else {
            usize::try_from((raw as u64).wrapping_add(self.index_base)).ok()?
        };
        (idx < slice_len).then_some(idx)
    }

    fn collect_roots(&self, range: Range<usize>, out: &mut Vec<CollectionHandle>) -> Result<(), u32> {
        for slice in &self.slices {
            for raw in range.clone() {
                let Some(idx) = self.slice_index(raw, slice.len) else {
                    continue;
                };
                let Some(row_addr) = slice.ptr.checked_add(idx.checked_mul(slice.stride).ok_or(TrapCode::Panic as u32)?) else {
                    return Err(TrapCode::Panic as u32);
                };
                let res = with_bytes(row_addr as *const u8, slice.stride, |row| {
                    for slot in &slice.slots {
                        if let Err(code) = slot.collect(row, out) {
                            return Err(code as u32);
                        }
                    }
                    Ok(())
                });
                match res {
                    Some(Ok(())) => {}
                    Some(Err(code)) => return Err(code),
                    None => return Err(TrapCode::Panic as u32),
                }
            }
        }
        Ok(())
    }

    fn rewrite_roots(
        &self,
        range: Range<usize>,
        remap: &HashMap<CollectionHandle, u64>,
    ) -> Result<(), u32> {
        for slice in &self.slices {
            for raw in range.clone() {
                let Some(idx) = self.slice_index(raw, slice.len) else {
                    continue;
                };
                let Some(row_addr) = slice.ptr.checked_add(idx.checked_mul(slice.stride).ok_or(TrapCode::Panic as u32)?) else {
                    return Err(TrapCode::Panic as u32);
                };
                let res = with_bytes_mut(row_addr as *mut u8, slice.stride, |row| {
                    for slot in &slice.slots {
                        if let Err(code) = slot.rewrite(row, remap) {
                            return Err(code as u32);
                        }
                    }
                    Ok(())
                });
                match res {
                    Some(Ok(())) => {}
                    Some(Err(code)) => return Err(code),
                    None => return Err(TrapCode::Panic as u32),
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ParHandlePool {
    pending_buffers: HashMap<u64, Buffer>,
    pending_tables: HashMap<u64, HostTable>,
    pending_columns: HashMap<u64, HostColumns>,
    pending_owners: HashMap<CollectionHandle, CollectionId>,
    returned_buffers: HashMap<u64, Buffer>,
    returned_tables: HashMap<u64, HostTable>,
    returned_columns: HashMap<u64, HostColumns>,
    returned_owners: HashMap<CollectionHandle, CollectionId>,
    base_tbl: u64,
    base_col: u64,
    next_tbl: u64,
    next_col: u64,
    stdout: String,
    allocs: u64,
    frees: u64,
    drops: u64,
    error: Option<u32>,
}

fn read_u64_le_or_ne(bytes: &[u8], off: usize) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(off..off.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_ne_bytes(raw))
}

fn flush_all_dirty_columns(host: &mut JitHostState) -> Result<(), u32> {
    if host.columns.is_empty() {
        return Ok(());
    }
    let col_ids: Vec<u64> = host.columns.keys().copied().collect();
    for id in col_ids {
        if let Some(mut cols) = host.columns.remove(&id) {
            let res = cols.flush_dirty(&host.module);
            host.columns.insert(id, cols);
            if let Err(code) = res {
                return Err(code as u32);
            }
        }
    }
    Ok(())
}

fn restore_pending(host: &mut JitHostState, pool: &mut ParHandlePool) {
    for (id, mut buf) in pool.pending_buffers.drain() {
        if host.memory_budget.is_active() && buf.charged_bytes > 0 {
            if charge_host_memory(&mut host.memory_budget, buf.charged_bytes).is_err() {
                buf.charged_bytes = 0;
            }
        } else {
            buf.charged_bytes = 0;
        }
        let used = (buf.len as usize).saturating_mul(buf.stride);
        let (sid, epoch) = host.shadow.register_heap(
            buf.data.guard_id(),
            buf.data.as_mut_ptr() as usize,
            used,
            RegionKind::BufferData,
            true,
            true,
        );
        buf.shadow_id = sid;
        buf.shadow_epoch = epoch;
        host.buffers.insert(id, buf);
    }
    for (id, mut tbl) in pool.pending_tables.drain() {
        if host.memory_budget.is_active() && tbl.charged_bytes > 0 {
            if charge_host_memory(&mut host.memory_budget, tbl.charged_bytes).is_err() {
                tbl.charged_bytes = 0;
            }
        } else {
            tbl.charged_bytes = 0;
        }
        host.tables.insert(id, tbl);
    }
    for (id, mut cols) in pool.pending_columns.drain() {
        if host.memory_budget.is_active() && cols.charged_bytes > 0 {
            if charge_host_memory(&mut host.memory_budget, cols.charged_bytes).is_err() {
                cols.charged_bytes = 0;
            }
        } else {
            cols.charged_bytes = 0;
        }
        host.columns.insert(id, cols);
    }
    if let Some(trace) = &mut host.collection_trace {
        for (h, cid) in pool.pending_owners.drain() {
            trace.insert_owner(h, cid);
        }
    }
}

/// Prepares disjoint handle ownership transfer for a `par for` call when any
/// write slice element type may own host collections (`Buffer`/`Table`/`Columns`).
pub(super) fn prepare_par_handles(
    host: &mut JitHostState,
    map_fid: u32,
    len: usize,
    user_ctx: u64,
) -> Result<Option<(ParWritePlan, Mutex<ParHandlePool>)>, u32> {
    if len == 0 {
        return Ok(None);
    }
    let meta = host.module.functions.iter().find_map(|f| match &f.intrinsic {
        Some(MirIntrinsic::ParForReduce {
            map_leaf,
            disjoint_writes: Some(meta),
            ..
        }) if map_leaf.0 == map_fid => Some(meta.clone()),
        _ => None,
    });
    let Some(meta) = meta else {
        return Ok(None);
    };
    let env_bytes = {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, _, Some(buf))) = cells.get(&user_ctx) else {
            return Err(TrapCode::StaleHandle as u32);
        };
        buf.as_bytes().to_vec()
    };
    let Some(sdef) = host.module.structs.get(meta.env_struct.index()) else {
        return Err(TrapCode::Panic as u32);
    };
    let Some(slay) = compute_struct_layout(&host.module, meta.env_struct, LayoutRule::Abi) else {
        return Err(TrapCode::Panic as u32);
    };
    let mut slices = Vec::new();
    for &fi in &meta.write_fields {
        let (Some(field), Some(fl)) = (sdef.fields.get(fi as usize), slay.fields.get(fi as usize)) else {
            return Err(TrapCode::Panic as u32);
        };
        let Type::Slice { mutable: true, elem } = &field.ty else {
            return Err(TrapCode::Panic as u32);
        };
        if !type_contains_table(&host.module, elem) {
            continue;
        }
        let off = fl.offset as usize;
        let (Some(ptr), Some(slice_len)) = (
            read_u64_le_or_ne(&env_bytes, off),
            off.checked_add(8).and_then(|o| read_u64_le_or_ne(&env_bytes, o)),
        ) else {
            return Err(TrapCode::Panic as u32);
        };
        if ptr == 0 || slice_len == 0 {
            continue;
        }
        let Some(stride) = array_elem_stride(&host.module, elem) else {
            return Err(TrapCode::Panic as u32);
        };
        let mut slots = Vec::new();
        collection_slots(&host.module, elem, 0, &mut slots);
        if slots.is_empty() {
            continue;
        }
        slices.push(ParWriteSlice {
            ptr: ptr as usize,
            len: usize::try_from(slice_len).map_err(|_| TrapCode::Panic as u32)?,
            stride: stride.max(1) as usize,
            slots,
        });
    }
    if slices.is_empty() {
        return Ok(None);
    }
    let index_base = match meta.index_base {
        ParIndexBase::Zero => 0,
        ParIndexBase::Const(v) => v,
        ParIndexBase::EnvField(fi) => {
            let Some(fl) = slay.fields.get(fi as usize) else {
                return Err(TrapCode::Panic as u32);
            };
            read_u64_le_or_ne(&env_bytes, fl.offset as usize).ok_or(TrapCode::Panic as u32)?
        }
    };
    let plan = ParWritePlan {
        slices,
        index_base,
        signed_i32: meta.binder_signed_i32,
    };

    if let Err(code) = host.flush_table_borrows(None) {
        return Err(code as u32);
    }
    flush_all_dirty_columns(host)?;

    let mut pending = Vec::new();
    plan.collect_roots(0..len, &mut pending)?;

    let mut pool = ParHandlePool {
        base_tbl: host.next_table_handle,
        base_col: host.next_columns_handle,
        next_tbl: host.next_table_handle,
        next_col: host.next_columns_handle,
        ..ParHandlePool::default()
    };
    let mut seen = HashSet::new();
    while let Some(handle) = pending.pop() {
        match handle {
            CollectionHandle::Table(0) | CollectionHandle::Columns(0) => continue,
            h if !seen.insert(h) => continue,
            CollectionHandle::Table(id) => {
                if let Some(buf) = host.buffers.remove(&id) {
                    let st = buf.verify_canary(&mut host.shadow, &host.module);
                    if st != 0 {
                        host.buffers.insert(id, buf);
                        restore_pending(host, &mut pool);
                        return Err(st);
                    }
                    if let Err(code) = buf.owned_handles(&host.module, 0..buf.len, &mut pending) {
                        host.buffers.insert(id, buf);
                        restore_pending(host, &mut pool);
                        return Err(code as u32);
                    }
                    host.memory_budget.release(buf.charged_bytes);
                    host.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                    host.drop_pending_for(id, None);
                    if let Some(cid) = host.collection_trace.as_mut().and_then(|t| t.take_owner(handle)) {
                        pool.pending_owners.insert(handle, cid);
                    }
                    pool.pending_buffers.insert(id, buf);
                } else if let Some(tbl) = host.tables.remove(&id) {
                    if let Err(code) = tbl.owned_handles(&host.module, 0..tbl.instance.len(), &mut pending) {
                        host.tables.insert(id, tbl);
                        restore_pending(host, &mut pool);
                        return Err(code as u32);
                    }
                    host.memory_budget.release(tbl.charged_bytes);
                    host.drop_pending_for(id, None);
                    if let Some(cid) = host.collection_trace.as_mut().and_then(|t| t.take_owner(handle)) {
                        pool.pending_owners.insert(handle, cid);
                    }
                    pool.pending_tables.insert(id, tbl);
                } else {
                    restore_pending(host, &mut pool);
                    return Err(TrapCode::StaleHandle as u32);
                }
            }
            CollectionHandle::Columns(id) => {
                let Some(mut cols) = host.columns.remove(&id) else {
                    restore_pending(host, &mut pool);
                    return Err(TrapCode::StaleHandle as u32);
                };
                if let Err(code) = cols.owned_handles(&host.module, 0..cols.instance.len, &mut pending) {
                    host.columns.insert(id, cols);
                    restore_pending(host, &mut pool);
                    return Err(code as u32);
                }
                let st = cols.invalidate_bufs(&mut host.shadow, &host.module, RetireReason::Freed);
                if st != 0 {
                    host.columns.insert(id, cols);
                    restore_pending(host, &mut pool);
                    return Err(st);
                }
                host.memory_budget.release(cols.charged_bytes);
                if let Some(cid) = host.collection_trace.as_mut().and_then(|t| t.take_owner(handle)) {
                    pool.pending_owners.insert(handle, cid);
                }
                pool.pending_columns.insert(id, cols);
            }
        }
    }
    Ok(Some((plan, Mutex::new(pool))))
}

fn rollback_child_to_pool(pool: &mut ParHandlePool, child: &mut JitHostState) {
    for (id, buf) in child.buffers.drain() {
        let h = CollectionHandle::Table(id);
        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(h)) {
            pool.pending_owners.insert(h, cid);
        }
        pool.pending_buffers.insert(id, buf);
    }
    for (id, tbl) in child.tables.drain() {
        let h = CollectionHandle::Table(id);
        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(h)) {
            pool.pending_owners.insert(h, cid);
        }
        pool.pending_tables.insert(id, tbl);
    }
    for (id, cols) in child.columns.drain() {
        let h = CollectionHandle::Columns(id);
        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(h)) {
            pool.pending_owners.insert(h, cid);
        }
        pool.pending_columns.insert(id, cols);
    }
}

fn table_footprint_bytes(module: &slime_mir::Module, tbl: &HostTable) -> u64 {
    if tbl.instance.capacity == 0 {
        return 0;
    }
    let row = module
        .soa_columns_for(&tbl.elem_ty)
        .into_iter()
        .map(|(_, ty)| crate::layout::type_size_abi(module, &ty).unwrap_or(8) as u64)
        .fold(0u64, u64::saturating_add)
        .saturating_add(16);
    (tbl.instance.capacity as u64).saturating_mul(row)
}

fn columns_footprint_bytes(module: &slime_mir::Module, cols: &HostColumns) -> u64 {
    if cols.instance.capacity == 0 {
        return 0;
    }
    let row = module
        .soa_columns_for(&cols.elem_ty)
        .into_iter()
        .map(|(_, ty)| crate::layout::type_size_abi(module, &ty).unwrap_or(8) as u64)
        .fold(0u64, u64::saturating_add);
    (cols.instance.capacity as u64).saturating_mul(row)
}

/// Moves the handles owned by `plan.slices[range]` from `pool` into `child` atomically.
pub(super) fn attach_par_child(
    pool_mu: &Mutex<ParHandlePool>,
    plan: &ParWritePlan,
    range: Range<usize>,
    child: &mut JitHostState,
) -> Result<(), u32> {
    let mut pending = Vec::new();
    plan.collect_roots(range, &mut pending)?;
    let mut pool = pool_mu.lock().unwrap_or_else(|e| e.into_inner());
    child.next_table_handle = pool.base_tbl;
    child.next_columns_handle = pool.base_col;
    let mut seen = HashSet::new();
    while let Some(handle) = pending.pop() {
        match handle {
            CollectionHandle::Table(0) | CollectionHandle::Columns(0) => continue,
            h if !seen.insert(h) => continue,
            CollectionHandle::Table(id) => {
                if let Some(buf) = pool.pending_buffers.remove(&id) {
                    if let Err(code) = buf.owned_handles(&child.module, 0..buf.len, &mut pending) {
                        pool.pending_buffers.insert(id, buf);
                        rollback_child_to_pool(&mut pool, child);
                        return Err(code as u32);
                    }
                    if let Some(cid) = pool.pending_owners.remove(&handle) {
                        if let Some(trace) = &mut child.collection_trace {
                            trace.insert_owner(handle, cid);
                        }
                    }
                    child.buffers.insert(id, buf);
                } else if let Some(tbl) = pool.pending_tables.remove(&id) {
                    if let Err(code) = tbl.owned_handles(&child.module, 0..tbl.instance.len(), &mut pending) {
                        pool.pending_tables.insert(id, tbl);
                        rollback_child_to_pool(&mut pool, child);
                        return Err(code as u32);
                    }
                    if let Some(cid) = pool.pending_owners.remove(&handle) {
                        if let Some(trace) = &mut child.collection_trace {
                            trace.insert_owner(handle, cid);
                        }
                    }
                    child.tables.insert(id, tbl);
                } else {
                    rollback_child_to_pool(&mut pool, child);
                    return Err(TrapCode::StaleHandle as u32);
                }
            }
            CollectionHandle::Columns(id) => {
                let Some(cols) = pool.pending_columns.remove(&id) else {
                    rollback_child_to_pool(&mut pool, child);
                    return Err(TrapCode::StaleHandle as u32);
                };
                if let Err(code) = cols.owned_handles(&child.module, 0..cols.instance.len, &mut pending) {
                    pool.pending_columns.insert(id, cols);
                    rollback_child_to_pool(&mut pool, child);
                    return Err(code as u32);
                }
                if let Some(cid) = pool.pending_owners.remove(&handle) {
                    if let Some(trace) = &mut child.collection_trace {
                        trace.insert_owner(handle, cid);
                    }
                }
                child.columns.insert(id, cols);
            }
        }
    }
    Ok(())
}

/// Returns live handles reachable from `plan.slices[range]` back into `pool`
/// (remapping any IDs newly allocated by `child`) and releases orphaned child temps.
pub(super) fn merge_par_child(
    pool_mu: &Mutex<ParHandlePool>,
    plan: &ParWritePlan,
    range: Range<usize>,
    child: &mut JitHostState,
) {
    let mut first_err = None;
    if let Err(code) = child.flush_table_borrows(None) {
        first_err.get_or_insert(code as u32);
    }
    if let Err(code) = flush_all_dirty_columns(child) {
        first_err.get_or_insert(code);
    }
    let mut pending = Vec::new();
    if let Err(code) = plan.collect_roots(range.clone(), &mut pending) {
        first_err.get_or_insert(code);
    }
    let mut live = Vec::new();
    let mut seen = HashSet::new();
    while let Some(handle) = pending.pop() {
        match handle {
            CollectionHandle::Table(0) | CollectionHandle::Columns(0) => continue,
            h if !seen.insert(h) => continue,
            CollectionHandle::Table(id) => {
                if let Some(buf) = child.buffers.get(&id) {
                    if let Err(code) = buf.owned_handles(&child.module, 0..buf.len, &mut pending) {
                        first_err.get_or_insert(code as u32);
                    }
                    live.push(handle);
                } else if let Some(tbl) = child.tables.get(&id) {
                    if let Err(code) = tbl.owned_handles(&child.module, 0..tbl.instance.len(), &mut pending) {
                        first_err.get_or_insert(code as u32);
                    }
                    live.push(handle);
                } else {
                    first_err.get_or_insert(TrapCode::StaleHandle as u32);
                }
            }
            CollectionHandle::Columns(id) => {
                if let Some(cols) = child.columns.get(&id) {
                    if let Err(code) = cols.owned_handles(&child.module, 0..cols.instance.len, &mut pending) {
                        first_err.get_or_insert(code as u32);
                    }
                    live.push(handle);
                } else {
                    first_err.get_or_insert(TrapCode::StaleHandle as u32);
                }
            }
        }
    }

    {
        let mut pool = pool_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut remap = HashMap::with_capacity(live.len());
        let mut has_remap = false;
        for &handle in &live {
            let new_id = match handle {
                CollectionHandle::Table(id) if id >= pool.base_tbl => {
                    let Some(next) = pool.next_tbl.checked_add(1) else {
                        first_err.get_or_insert(TrapCode::OutOfMemory as u32);
                        break;
                    };
                    let fresh = pool.next_tbl;
                    pool.next_tbl = next;
                    has_remap = true;
                    fresh
                }
                CollectionHandle::Table(id) => id,
                CollectionHandle::Columns(id) if id >= pool.base_col => {
                    let Some(next) = pool.next_col.checked_add(1) else {
                        first_err.get_or_insert(TrapCode::OutOfMemory as u32);
                        break;
                    };
                    let fresh = pool.next_col;
                    pool.next_col = next;
                    has_remap = true;
                    fresh
                }
                CollectionHandle::Columns(id) => id,
            };
            remap.insert(handle, new_id);
        }
        if has_remap {
            if let Err(code) = plan.rewrite_roots(range, &remap) {
                first_err.get_or_insert(code);
            }
        }
        for old_handle in live {
            let Some(&new_id) = remap.get(&old_handle) else {
                continue;
            };
            match old_handle {
                CollectionHandle::Table(old_id) => {
                    let new_handle = CollectionHandle::Table(new_id);
                    if let Some(mut buf) = child.buffers.remove(&old_id) {
                        if has_remap && buf.len > 0 && type_contains_table(&child.module, &buf.elem) {
                            let mut slots = Vec::new();
                            collection_slots(&child.module, &buf.elem, 0, &mut slots);
                            let stride = buf.stride;
                            let count = buf.len as usize;
                            let data = buf.data.as_bytes_mut();
                            for i in 0..count {
                                let row = &mut data[i * stride..(i + 1) * stride];
                                for slot in &slots {
                                    if let Err(code) = slot.rewrite(row, &remap) {
                                        first_err.get_or_insert(code as u32);
                                    }
                                }
                            }
                        }
                        child.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(old_handle)) {
                            pool.returned_owners.insert(new_handle, cid);
                        }
                        pool.returned_buffers.insert(new_id, buf);
                    } else if let Some(mut tbl) = child.tables.remove(&old_id) {
                        if has_remap {
                            if let Err(code) = tbl.remap_handles(&child.module, &remap) {
                                first_err.get_or_insert(code as u32);
                            }
                        }
                        tbl.instance.arena_id = new_id as u32;
                        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(old_handle)) {
                            pool.returned_owners.insert(new_handle, cid);
                        }
                        pool.returned_tables.insert(new_id, tbl);
                    }
                }
                CollectionHandle::Columns(old_id) => {
                    let new_handle = CollectionHandle::Columns(new_id);
                    if let Some(mut cols) = child.columns.remove(&old_id) {
                        if let Err(code) = cols.remap_handles(&child.module, &remap) {
                            first_err.get_or_insert(code as u32);
                        }
                        let st = cols.invalidate_bufs(&mut child.shadow, &child.module, RetireReason::Freed);
                        if st != 0 {
                            first_err.get_or_insert(st);
                        }
                        if let Some(cid) = child.collection_trace.as_mut().and_then(|t| t.take_owner(old_handle)) {
                            pool.returned_owners.insert(new_handle, cid);
                        }
                        pool.returned_columns.insert(new_id, cols);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            pool.error.get_or_insert(err);
        }
    }

    // Release any handles left behind in `child` (e.g. temporaries abandoned by a mid-chunk trap).
    let leftovers: Vec<CollectionHandle> = child
        .buffers
        .keys()
        .chain(child.tables.keys())
        .copied()
        .map(CollectionHandle::Table)
        .chain(child.columns.keys().copied().map(CollectionHandle::Columns))
        .collect();
    if !leftovers.is_empty() {
        let _ = child.release_collections(leftovers, true);
    }
    let mut pool = pool_mu.lock().unwrap_or_else(|e| e.into_inner());
    pool.stdout.push_str(&child.stdout);
    pool.allocs += child.alloc_count;
    pool.frees += child.free_count;
    pool.drops += child.drop_count;
}

/// Re-attaches all pending and returned handles into `host`, reconciling ID counters,
/// shadow registrations, memory budget, collection trace owners, and counters.
pub(super) fn finish_par_handles(host: &mut JitHostState, mut pool: ParHandlePool) -> Result<(), u32> {
    host.next_table_handle = host.next_table_handle.max(pool.next_tbl);
    host.next_columns_handle = host.next_columns_handle.max(pool.next_col);
    let mut first_err = pool.error.take();
    restore_pending(host, &mut pool);
    for (id, mut buf) in pool.returned_buffers.drain() {
        let charge = if host.memory_budget.is_active() {
            (buf.capacity as u64)
                .saturating_mul(buf.stride as u64)
                .max(buf.charged_bytes)
        } else {
            0
        };
        if charge > 0 {
            if let Err(code) = charge_host_memory(&mut host.memory_budget, charge) {
                first_err.get_or_insert(code as u32);
                buf.charged_bytes = 0;
            } else {
                buf.charged_bytes = charge;
            }
        } else {
            buf.charged_bytes = 0;
        }
        let used = (buf.len as usize).saturating_mul(buf.stride);
        let (sid, epoch) = host.shadow.register_heap(
            buf.data.guard_id(),
            buf.data.as_mut_ptr() as usize,
            used,
            RegionKind::BufferData,
            true,
            true,
        );
        buf.shadow_id = sid;
        buf.shadow_epoch = epoch;
        host.buffers.insert(id, buf);
    }
    for (id, mut tbl) in pool.returned_tables.drain() {
        let charge = if host.memory_budget.is_active() {
            table_footprint_bytes(&host.module, &tbl).max(tbl.charged_bytes)
        } else {
            0
        };
        if charge > 0 {
            if let Err(code) = charge_host_memory(&mut host.memory_budget, charge) {
                first_err.get_or_insert(code as u32);
                tbl.charged_bytes = 0;
            } else {
                tbl.charged_bytes = charge;
            }
        } else {
            tbl.charged_bytes = 0;
        }
        host.tables.insert(id, tbl);
    }
    for (id, mut cols) in pool.returned_columns.drain() {
        let charge = if host.memory_budget.is_active() {
            columns_footprint_bytes(&host.module, &cols).max(cols.charged_bytes)
        } else {
            0
        };
        if charge > 0 {
            if let Err(code) = charge_host_memory(&mut host.memory_budget, charge) {
                first_err.get_or_insert(code as u32);
                cols.charged_bytes = 0;
            } else {
                cols.charged_bytes = charge;
            }
        } else {
            cols.charged_bytes = 0;
        }
        host.columns.insert(id, cols);
    }
    if let Some(trace) = &mut host.collection_trace {
        for (h, cid) in pool.returned_owners.drain() {
            trace.insert_owner(h, cid);
        }
    }
    host.stdout.push_str(&pool.stdout);
    host.alloc_count += pool.allocs;
    host.free_count += pool.frees;
    host.drop_count += pool.drops;
    first_err.map_or(Ok(()), Err)
}
