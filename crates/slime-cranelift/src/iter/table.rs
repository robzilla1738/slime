use std::sync::Arc;

use slime_mir::{TrapCode, Type};
use slime_vm::{TableInstance, Value};

use crate::layout::{
    marshal_value, marshal_value_with_cols, type_size_abi,
    unmarshal_value_with_cols, write_default_bytes, CollectionHandle,
};
use crate::shadow::{
    RegionKind, RetireReason,
};
use crate::trampoline::{
    call_dispatch, read_raw_handle, with_bytes, with_bytes_mut, with_host_mut, with_u64_slice, write_raw_handle, write_raw_u32, write_raw_u64,
    write_raw_u8, AlignedBuf, JitContext,
};
use crate::runtime::*;
use crate::iter::{buffer::{is_buffer, insert_buffer_tree, Buffer}, columns::HostColumns};

/// Logical row storage. A packed scalar uses its declared width even when
/// the JIT keeps a wider carrier for indexing and slice operations.
fn requested_bytes(module: &slime_mir::Module, table_id: u32, capacity: u32) -> u64 {
    let table = &module.tables[table_id as usize];
    let ty = &module.table_types[table.elem_type.index()];
    let width = |t: &Type| u64::from(type_size_abi(module, t).unwrap_or(8));
    let row = if let Some(layout) = &ty.buffer {
        match layout.narrow_bits {
            Some(8) => 1,
            Some(16) => 2,
            _ => u64::from(crate::layout::array_elem_stride(module, &ty.elem_ty).unwrap_or(8).max(1)),
        }
    } else {
        let payload = match &ty.elem_ty {
            Type::Struct(id) => module.structs[id.index()].fields.iter()
                .map(|field| width(&field.ty))
                .fold(0, u64::saturating_add),
            elem => width(elem),
        };
        payload.saturating_add(16) // slot and dense index
    };
    row.saturating_mul(u64::from(capacity))
}

pub(crate) extern "C" fn rt_table_new(
    ctx: *mut JitContext,
    table_id: u32,
    capacity: u32,
    out_handle: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let (sid, cols, elem_ty) = match table_elem_ty_for_id(&host.module, table_id) {
            Ok(v) => v,
            Err(code) => return err_code(code),
        };
        if out_handle.is_null() {
            return err_code(TrapCode::Panic);
        }
        if let Err(st) = host.shadow_check_write(out_handle, 8) {
            return st;
        }
        let id = host.next_table_handle;
        let is_buf = is_buffer(&host.module, table_id);
        let charged = if capacity > 0 && host.memory_budget.is_active() {
            let row = if is_buf {
                crate::layout::array_elem_stride(&host.module, &elem_ty)
                    .unwrap_or(8)
                    .max(1) as u64
            } else {
                cols.iter()
                    .map(|(_, ty)| type_size_abi(&host.module, ty).unwrap_or(8) as u64)
                    .fold(0u64, u64::saturating_add)
                    .saturating_add(16)
            };
            let Ok(bytes) = crate::limits::checked_alloc_bytes(capacity as u64, row) else {
                return err_code(TrapCode::OutOfMemory);
            };
            if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                return err_code(code);
            }
            bytes
        } else {
            0
        };
        if is_buf {
            let mut buf = match Buffer::new(&host.module, table_id, elem_ty, capacity, &mut host.shadow) {
                Ok(buf) => buf,
                Err(code) => {
                    host.memory_budget.release(charged);
                    return err_code(code);
                }
            };
            buf.charged_bytes = charged;
            host.buffers.insert(id, buf);
        } else {
            let mut inst = match TableInstance::try_new(table_id, sid, cols, capacity) {
                Ok(inst) => inst,
                Err(code) => {
                    host.memory_budget.release(charged);
                    return err_code(code);
                }
            };
            inst.arena_id = id as u32;
            host.tables.insert(id, HostTable {
                instance: inst,
                elem_ty,
                charged_bytes: charged,
            });
        }
        host.next_table_handle += 1;
        if capacity > 0 {
            host.record_alloc(requested_bytes(&host.module, table_id, capacity));
        }
        if !write_raw_u64(out_handle, id) {
            return err_code(TrapCode::Panic);
        }
        if let Some(trace) = &mut host.collection_trace {
            trace.create(CollectionHandle::Table(id));
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_buffer_capacity(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out, 4) {
            return st;
        }
        let Some(buf) = host.read_buffer(handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if write_raw_u32(out, buf.capacity) { ok() } else { err_code(TrapCode::Panic) }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_table_metric(ctx: *mut JitContext, handle: u64, metric: u32, out: *mut u8) -> u32 {
    use slime_mir::TableMetric;
    let metric = match metric {
        0 => TableMetric::Capacity,
        1 => TableMetric::Holes,
        2 => TableMetric::Retired,
        3 => TableMetric::Growth,
        _ => return err_code(TrapCode::Panic),
    };
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out, 4) {
            return st;
        }
        let Some(table) = host.tables.get(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if write_raw_u32(out, table.instance.metric(metric)) { ok() } else { err_code(TrapCode::Panic) }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_table_len(ctx: *mut JitContext, tbl_handle: u64, out_len: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_len, 4) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return if write_raw_u32(out_len, buf.len) { ok() } else { err_code(TrapCode::Panic) };
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if !write_raw_u32(out_len, tbl.instance.len()) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_reserve(ctx: *mut JitContext, tbl_handle: u64, additional: u32) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            let mut charged = 0u64;
            if host.memory_budget.is_active() && additional > 0 {
                let needed = match buf.len.checked_add(additional) {
                    Some(n) => n,
                    None => return err_code(TrapCode::IntegerOverflow),
                };
                if needed > buf.capacity {
                    let next_cap = buf.capacity.saturating_mul(2).max(needed);
                    let grow = (next_cap - buf.capacity) as u64;
                    let Ok(bytes) = crate::limits::checked_alloc_bytes(grow, buf.stride as u64) else {
                        return err_code(TrapCode::OutOfMemory);
                    };
                    if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                        return err_code(code);
                    }
                    charged = bytes;
                }
            }
            return match buf.reserve(additional, &mut host.shadow, &module) {
                Ok(grew) => {
                    if grew {
                        buf.charged_bytes = buf.charged_bytes.saturating_add(charged);
                        let bytes = requested_bytes(&module, buf.table_id, buf.capacity);
                        host.record_alloc(bytes);
                    } else {
                        host.memory_budget.release(charged);
                    }
                    ok()
                }
                Err(code) => {
                    host.memory_budget.release(charged);
                    code
                }
            };
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let mut charged = 0u64;
        if host.memory_budget.is_active() && additional > 0 {
            let needed = match tbl.instance.len().checked_add(additional) {
                Some(n) => n,
                None => return err_code(TrapCode::IntegerOverflow),
            };
            if needed > tbl.instance.capacity {
                let grow = (needed - tbl.instance.capacity) as u64;
                let row = type_size_abi(&module, &tbl.elem_ty).unwrap_or(8) as u64 + 16;
                let Ok(bytes) = crate::limits::checked_alloc_bytes(grow, row) else {
                    return err_code(TrapCode::OutOfMemory);
                };
                if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                    return err_code(code);
                }
                charged = bytes;
            }
        }
        match tbl.instance.reserve(additional) {
            Ok(grew) => {
                if grew {
                    tbl.charged_bytes = tbl.charged_bytes.saturating_add(charged);
                    let bytes = requested_bytes(&module, tbl.instance.table_id, tbl.instance.capacity);
                    host.record_alloc(bytes);
                } else {
                    host.memory_budget.release(charged);
                }
                ok()
            }
            Err(code) => {
                host.memory_budget.release(charged);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_contains(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_bool, 1)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let has = tbl.instance.contains(h);
        if !write_raw_u8(out_bool, u8::from(has)) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_insert(
    ctx: *mut JitContext,
    tbl_handle: u64,
    val_ptr: *const u8,
    val_len: u32,
    out_h_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Err(st) = host.shadow_check_write(out_h_ptr, 12) {
            return st;
        }
        let module = Arc::clone(&host.module);
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            let mut charged = 0u64;
            if host.memory_budget.is_active() && buf.len >= buf.capacity {
                let Some(needed) = buf.len.checked_add(1) else {
                    return err_code(TrapCode::IntegerOverflow);
                };
                let next_cap = buf.capacity.saturating_mul(2).max(needed);
                let grow = (next_cap - buf.capacity) as u64;
                let Ok(bytes) = crate::limits::checked_alloc_bytes(grow, buf.stride as u64) else {
                    return err_code(TrapCode::OutOfMemory);
                };
                if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                    return err_code(code);
                }
                charged = bytes;
            }
            return match buf.push(val_ptr, val_len, out_h_ptr, &mut host.shadow, &module) {
                Ok(grew) => {
                    if grew {
                        buf.charged_bytes = buf.charged_bytes.saturating_add(charged);
                        let bytes = requested_bytes(&module, buf.table_id, buf.capacity);
                        host.record_alloc(bytes);
                    } else {
                        host.memory_budget.release(charged);
                    }
                    ok()
                }
                Err(code) => {
                    host.memory_budget.release(charged);
                    code
                }
            };
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let mut charged = 0u64;
        if host.memory_budget.is_active() && tbl.instance.len() >= tbl.instance.capacity {
            let cap = tbl.instance.capacity;
            let new_cap = if cap == 0 {
                4
            } else {
                match cap.checked_mul(2) {
                    Some(v) => v,
                    None => return err_code(TrapCode::OutOfMemory),
                }
            };
            let grow = (new_cap - cap) as u64;
            let row = type_size_abi(&module, &tbl.elem_ty).unwrap_or(8) as u64 + 16;
            let Ok(bytes) = crate::limits::checked_alloc_bytes(grow, row) else {
                return err_code(TrapCode::OutOfMemory);
            };
            if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                return err_code(code);
            }
            charged = bytes;
        }
        match tbl.instance.insert(val) {
            Ok((h, did_alloc)) => {
                if did_alloc {
                    tbl.charged_bytes = tbl.charged_bytes.saturating_add(charged);
                    let bytes = requested_bytes(&module, tbl.instance.table_id, tbl.instance.capacity);
                    host.record_alloc(bytes);
                } else {
                    host.memory_budget.release(charged);
                }
                if !write_raw_handle(out_h_ptr, h) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                host.memory_budget.release(charged);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_try_insert(
    ctx: *mut JitContext,
    tbl_handle: u64,
    val_ptr: *const u8,
    val_len: u32,
    result_enum_id: u32,
    out_enum_ptr: *mut u8,
    out_enum_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Err(st) = host.shadow_check_write(out_enum_ptr, out_enum_len as usize) {
            return st;
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let maybe_h = {
            let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
                return err_code(TrapCode::StaleHandle);
            };
            match tbl.instance.try_insert(val) {
                Ok(h) => h,
                Err(code) => return err_code(code),
            }
        };
        let eid = slime_mir::EnumId(result_enum_id);
        let module = Arc::clone(&host.module);
        let res = with_bytes_mut(out_enum_ptr, out_enum_len as usize, |dst| {
            dst.fill(0);
            let Some(edef) = module.enums.get(eid.index()) else {
                return Err(TrapCode::InvalidEnumTag);
            };
            let Some(elay) = crate::layout::compute_enum_layout(&module, eid) else {
                return Err(TrapCode::InvalidEnumTag);
            };
            match maybe_h {
                Some(h) => {
                    let ev = Value::Enum {
                        id: eid,
                        variant: 0,
                        payload: vec![Value::Handle(h)],
                    };
                    marshal_value(&module, &Type::Enum(eid), &ev, dst, &mut |_| Err(TrapCode::Panic))
                }
                None => {
                    let Some(tag_slot) = dst.get_mut(0..4) else {
                        return Err(TrapCode::Panic);
                    };
                    tag_slot.copy_from_slice(&1u32.to_ne_bytes());
                    if let (Some(vdef), Some(vlay)) = (edef.variants.get(1), elay.variants.get(1)) {
                        for (pty, &off) in vdef.payload.iter().zip(vlay.field_offsets.iter()) {
                            let psz = type_size_abi(&module, pty).map_err(|_| TrapCode::Panic)? as usize;
                            let start = off as usize;
                            let end = start + psz;
                            let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                            write_default_bytes(&module, pty, slice).map_err(|_| TrapCode::Panic)?;
                        }
                    }
                    Ok(())
                }
            }
        });
        match res {
            Some(Ok(())) => ok(),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_get(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_val_ptr: *mut u8,
    out_val_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_val_ptr, out_val_len as usize)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.read_buffer(tbl_handle) {
            if h.table_id != buf.table_id {
                return err_code(TrapCode::WrongTable);
            }
            if h.gen != 1 || h.slot >= buf.len {
                return err_code(TrapCode::StaleHandle);
            }
            return buf
                .read(h.slot, out_val_ptr, out_val_len)
                .map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match tbl.instance.get(h) {
            Ok(v) => v,
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.arena_id;
                record_table_trap_ops(host, tid, tbl.instance.len(), expected, Some(h), None, code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let res = with_bytes_mut(out_val_ptr, out_val_len as usize, |dst| {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                dst,
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        });
        match res {
            Some(Ok(())) => host
                .commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols)
                .map_or_else(err_code, |()| ok()),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_get_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_ref_ptr: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_ref_ptr, 8)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let dense = match tbl.instance.resolve_handle(h) {
            Ok(d) => d,
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.arena_id;
                record_table_trap_ops(host, tid, tbl.instance.len(), expected, Some(h), None, code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let Ok(elem_size) = type_size_abi(&host.module, &elem_ty) else {
            return err_code(TrapCode::Panic);
        };
        let val = tbl.instance.read_row(dense);
        let guard_id = host.shadow.next_guard_id();
        let mut buf = AlignedBuf::new_zeroed_for(elem_size as usize, guard_id);
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let mres = if elem_size > 0 {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                buf.as_bytes_mut(),
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        } else {
            Ok(())
        };
        if let Err(code) = mres {
            return err_code(code);
        }
        if let Err(code) = host.commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols) {
            return err_code(code);
        }
        let ptr_addr = buf.as_mut_ptr() as u64;
        let (shadow_id, shadow_epoch) = host.shadow.register_heap(
            guard_id,
            ptr_addr as usize,
            elem_size as usize,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        host.pending_row_borrows.push(PendingRowBorrow {
            tbl_handle,
            slot: h.slot,
            elem_ty,
            buf,
            shadow_id,
            shadow_epoch,
        });
        if !write_raw_u64(out_ref_ptr, ptr_addr) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_get_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    out_val_ptr: *mut u8,
    out_val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_val_ptr, out_val_len as usize) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return buf.read(dense_idx, out_val_ptr, out_val_len).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match tbl.instance.get_at(dense_idx) {
            Ok(v) => v,
            Err(code) => {
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let res = with_bytes_mut(out_val_ptr, out_val_len as usize, |dst| {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                dst,
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        });
        match res {
            Some(Ok(())) => host
                .commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols)
                .map_or_else(err_code, |()| ok()),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_handle_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    out_h_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_h_ptr, 12) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return buf.handle(dense_idx, out_h_ptr).map_or_else(err_code, |()| ok());
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.handle_at(dense_idx) {
            Ok(h) => {
                if !write_raw_handle(out_h_ptr, h) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_set(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_read(val_ptr, val_len as usize)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.set(h, val) {
            Ok(()) => {
                host.drop_pending_for(tbl_handle, Some(h.slot));
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_set_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.write(dense_idx, val_ptr, val_len).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let slot = tbl.instance.dense_to_slot.get(dense_idx as usize).copied();
        match tbl.instance.set_at(dense_idx, val) {
            Ok(()) => {
                if let Some(s) = slot {
                    host.drop_pending_for(tbl_handle, Some(s));
                }
                ok()
            }
            Err(code) => {
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_remove(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        if !out_bool.is_null() {
            host.shadow_check_write(out_bool, 1)?;
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.remove(h, out_bool, &mut host.shadow, false).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.remove_stable(h) {
            Ok(removed) => {
                if removed {
                    host.drop_pending_for(tbl_handle, Some(h.slot));
                }
                if !out_bool.is_null() && !write_raw_u8(out_bool, u8::from(removed)) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_swap_remove(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        if !out_bool.is_null() {
            host.shadow_check_write(out_bool, 1)?;
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.remove(h, out_bool, &mut host.shadow, true).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.swap_remove(h) {
            Ok(removed) => {
                if removed {
                    host.drop_pending_for(tbl_handle, Some(h.slot));
                }
                if !out_bool.is_null() && !write_raw_u8(out_bool, u8::from(removed)) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.arena_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_retain_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if extra_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let buf_info = with_host_mut(ctx, |host| {
        let buf = host.buffers.get(&tbl_handle)?;
        Some(buf.len)
    })
    .flatten();
    if let Some(orig_len) = buf_info {
        let mut keep = Vec::with_capacity(orig_len as usize);
        let mut cb_args = Vec::with_capacity(1 + extras.len());
        let elem_size = match with_host_mut(ctx, |host| {
            let buf = host.buffers.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            type_size_abi(&host.module, &buf.elem)
                .map(|s| s as usize)
                .map_err(|_| TrapCode::Panic)
        }) {
            Some(Ok(sz)) => sz,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let mut row_buf = with_host_mut(ctx, |host| host.alloc_buf_zeroed(elem_size))
            .unwrap_or_else(|| AlignedBuf::new_zeroed(elem_size));
        for dense_idx in 0..orig_len {
            let rd = with_host_mut(ctx, |host| {
                let buf = host.buffers.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                buf.read(dense_idx, row_buf.as_mut_ptr(), elem_size as u32)
            });
            match rd {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
            let (row_sid, row_epoch) = with_host_mut(ctx, |host| {
                host.shadow.register_heap(
                    row_buf.guard_id(),
                    row_buf.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                )
            })
            .unwrap_or((0, 0));
            cb_args.clear();
            cb_args.push(row_buf.as_mut_ptr() as u64);
            cb_args.extend_from_slice(&extras);
            let mut ret_byte = [0u8; 1];
            let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_byte);
            let can_st = with_host_mut(ctx, |host| {
                let st = host.check_buf_canary(&row_buf, row_epoch);
                host.shadow.retire_heap(row_sid, RetireReason::ScopeExit);
                st
            })
            .unwrap_or(0);
            if can_st != 0 {
                return can_st;
            }
            if status != 0 {
                return status;
            }
            let wr = with_host_mut(ctx, |host| {
                let buf = host.buffers.get_mut(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                buf.write(dense_idx, row_buf.as_bytes().as_ptr(), elem_size as u32)
            });
            match wr {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
            keep.push(ret_byte[0] != 0);
        }
        return with_host_mut(ctx, |host| {
            let Some(buf) = host.buffers.get_mut(&tbl_handle) else {
                return err_code(TrapCode::StaleHandle);
            };
            let discarded = match buf.retain(&host.module, &keep, &mut host.shadow) {
                Ok(discarded) => discarded,
                Err(code) => return err_code(code),
            };
            host.release_collections(discarded, true)
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic));
    }
    let setup = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
        let elem_size = type_size_abi(&host.module, &tbl.elem_ty).map_err(|_| TrapCode::Panic)?;
        let callback = host.module.functions.get(callback_id as usize).ok_or(TrapCode::Panic)?;
        Ok((tbl.instance.len(), tbl.elem_ty.clone(), elem_size as usize, callback.table_callback_handle().is_some()))
    });
    let (orig_len, elem_ty, elem_size, indexed) = match setup {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut keep = Vec::with_capacity(orig_len as usize);
    let mut row_buf = with_host_mut(ctx, |host| host.alloc_buf_zeroed(elem_size))
        .unwrap_or_else(|| AlignedBuf::new_zeroed(elem_size));
    let mut cb_args = Vec::with_capacity(1 + usize::from(indexed) + extras.len());
    // The dispatcher passes aggregate arguments by address. Keep one
    // guarded 12-byte handle buffer alive for this retain operation.
    let mut id_buf = indexed.then(|| {
        with_host_mut(ctx, |host| host.alloc_buf_zeroed(12))
            .unwrap_or_else(|| AlignedBuf::new_zeroed(12))
    });

    for dense_idx in 0..orig_len {
        let read_res = with_host_mut(ctx, |host| {
            let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            if let Some(buf) = &mut id_buf {
                let id = tbl.instance.handle_at(dense_idx)?;
                if !write_raw_handle(buf.as_mut_ptr(), id) {
                    return Err(TrapCode::Panic);
                }
            }
            let row = tbl.instance.read_row(dense_idx as usize);
            if elem_size > 0 {
                let module = Arc::clone(&host.module);
                let mut new_nested = Vec::new();
                let mut next_id = host.next_table_handle;
                let mut new_nested_cols = Vec::new();
                let mut next_col_id = host.next_columns_handle;
                marshal_value_with_cols(
                    &module,
                    &elem_ty,
                    &row,
                    row_buf.as_bytes_mut(),
                    &mut |t| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                        let nid = next_id;
                        next_id += 1;
                        new_nested.push((nid, t.clone(), nt_ty));
                        Ok(nid)
                    },
                    &mut |et, c| {
                        let cid = next_col_id;
                        next_col_id += 1;
                        new_nested_cols.push((cid, c.clone(), et.clone()));
                        Ok(cid)
                    },
                )?;
                host.next_table_handle = next_id;
                host.next_columns_handle = next_col_id;
                for (nid, nt, nt_ty) in new_nested {
                    insert_buffer_tree(
                        &module,
                        nid,
                        nt,
                        nt_ty,
                        &mut host.next_table_handle,
                        &mut host.next_columns_handle,
                        &mut host.buffers,
                        &mut host.tables,
                        &mut host.columns,
                        &mut host.shadow,
                    )?;
                }
                for (cid, nc, n_et) in new_nested_cols {
                    host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
                }
            }
            Ok(())
        });
        match read_res {
            Some(Ok(())) => {}
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        }

        let (row_sid, row_epoch) = with_host_mut(ctx, |host| {
            host.shadow.register_heap(
                row_buf.guard_id(),
                row_buf.as_mut_ptr() as usize,
                elem_size,
                RegionKind::TableRowBorrow,
                true,
                true,
            )
        })
        .unwrap_or((0, 0));
        cb_args.clear();
        let id_region = id_buf.as_mut().and_then(|buf| {
            cb_args.push(buf.as_mut_ptr() as u64);
            with_host_mut(ctx, |host| host.shadow.register_heap(
                buf.guard_id(), buf.as_mut_ptr() as usize, 12,
                RegionKind::TableRowBorrow, true, true,
            ))
        });
        cb_args.push(row_buf.as_mut_ptr() as u64);
        cb_args.extend_from_slice(&extras);
        let mut ret_byte = [0u8; 1];
        let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_byte);
        let can_st = with_host_mut(ctx, |host| {
            let st = host.check_buf_canary(&row_buf, row_epoch);
            host.shadow.retire_heap(row_sid, RetireReason::ScopeExit);
            if let (Some(buf), Some((sid, epoch))) = (&id_buf, id_region) {
                let id_status = host.check_buf_canary(buf, epoch);
                host.shadow.retire_heap(sid, RetireReason::ScopeExit);
                if id_status != 0 { return id_status; }
            }
            st
        })
        .unwrap_or(0);
        if can_st != 0 {
            return can_st;
        }
        if status != 0 {
            return status;
        }

        let write_res = with_host_mut(ctx, |host| {
            let updated = if elem_size == 0 {
                Value::Unit
            } else {
                unmarshal_value_with_cols(
                    &host.module,
                    &elem_ty,
                    row_buf.as_bytes(),
                    &|id| host.fetch_table(id),
                    &|id| host.fetch_columns(id),
                )?
            };
            let tbl = host
                .tables
                .get_mut(&tbl_handle)
                .ok_or(TrapCode::StaleHandle)?;
            tbl.instance.write_row(dense_idx as usize, updated)
        });
        match write_res {
            Some(Ok(())) => {}
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        }
        keep.push(ret_byte[0] != 0);
    }

    with_host_mut(ctx, |host| {
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        tbl.instance.compact_by_mask(&keep);
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_pair_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    ha_ptr: *const u8,
    hb_ptr: *const u8,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(ha_ptr, 12)?;
        host.shadow_check_read(hb_ptr, 12)?;
        host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let (Some(ha), Some(hb)) = (read_raw_handle(ha_ptr), read_raw_handle(hb_ptr)) else {
        return err_code(TrapCode::Panic);
    };
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };

    let prep = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let (da, db, elem_ty, elem_size, ra, rb) = {
            let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            let (da, db) = match tbl.instance.resolve_pair_mut(ha, hb) {
                Ok(pair) => pair,
                Err(code) => {
                    let tid = tbl.instance.arena_id;
                    let len = tbl.instance.len();
                    let expected = tbl.instance.slots.get(ha.slot as usize).map_or(0, |e| e.gen);
                    record_table_trap_ops(host, tid, len, expected, Some(ha), None, code);
                    return Err(code);
                }
            };
            let elem_ty = tbl.elem_ty.clone();
            let elem_size =
                type_size_abi(&host.module, &elem_ty).map_err(|_| TrapCode::Panic)? as usize;
            let (ra, rb) = if elem_size > 0 {
                (Some(tbl.instance.read_row(da)), Some(tbl.instance.read_row(db)))
            } else {
                (None, None)
            };
            (da, db, elem_ty, elem_size, ra, rb)
        };
        let mut buf_a = host.alloc_buf_zeroed(elem_size);
        let mut buf_b = host.alloc_buf_zeroed(elem_size);
        if let (Some(ra), Some(rb)) = (ra, rb) {
            let module = Arc::clone(&host.module);
            let mut new_nested = Vec::new();
            let mut next_id = host.next_table_handle;
            let mut new_nested_cols = Vec::new();
            let mut next_col_id = host.next_columns_handle;
            let mut reg_t = |t: &TableInstance| {
                let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                let nid = next_id;
                next_id += 1;
                new_nested.push((nid, t.clone(), nt_ty));
                Ok(nid)
            };
            let mut reg_c = |et: &Type, c: &slime_vm::ColumnsInstance| {
                let cid = next_col_id;
                next_col_id += 1;
                new_nested_cols.push((cid, c.clone(), et.clone()));
                Ok(cid)
            };
            marshal_value_with_cols(&module, &elem_ty, &ra, buf_a.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
            marshal_value_with_cols(&module, &elem_ty, &rb, buf_b.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
            host.next_table_handle = next_id;
            host.next_columns_handle = next_col_id;
            for (nid, nt, nt_ty) in new_nested {
                insert_buffer_tree(
                    &module,
                    nid,
                    nt,
                    nt_ty,
                    &mut host.next_table_handle,
                    &mut host.next_columns_handle,
                    &mut host.buffers,
                    &mut host.tables,
                    &mut host.columns,
                    &mut host.shadow,
                )?;
            }
            for (cid, nc, n_et) in new_nested_cols {
                host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
            }
        }
        let (sid_a, ep_a) = host.shadow.register_heap(
            buf_a.guard_id(),
            buf_a.as_mut_ptr() as usize,
            elem_size,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        let (sid_b, ep_b) = host.shadow.register_heap(
            buf_b.guard_id(),
            buf_b.as_mut_ptr() as usize,
            elem_size,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        Ok((da, db, elem_ty, elem_size, buf_a, buf_b, sid_a, ep_a, sid_b, ep_b))
    });
    let (da, db, elem_ty, elem_size, mut buf_a, mut buf_b, sid_a, ep_a, sid_b, ep_b) = match prep {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut cb_args = Vec::with_capacity(2 + extras.len());
    cb_args.push(buf_a.as_mut_ptr() as u64);
    cb_args.push(buf_b.as_mut_ptr() as u64);
    cb_args.extend_from_slice(&extras);
    let mut ret_dummy = [0u8; 0];
    let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_dummy);
    let can_st = with_host_mut(ctx, |host| {
        let sa = host.check_buf_canary(&buf_a, ep_a);
        let sb = host.check_buf_canary(&buf_b, ep_b);
        host.shadow.retire_heap_many(&[sid_a, sid_b], RetireReason::ScopeExit);
        if sa != 0 { sa } else { sb }
    })
    .unwrap_or(0);
    if can_st != 0 {
        return can_st;
    }
    if status != 0 {
        return status;
    }

    with_host_mut(ctx, |host| {
        let ua = if elem_size == 0 {
            Value::Unit
        } else {
            match unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                buf_a.as_bytes(),
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            ) {
                Ok(v) => v,
                Err(code) => return err_code(code),
            }
        };
        let ub = if elem_size == 0 {
            Value::Unit
        } else {
            match unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                buf_b.as_bytes(),
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            ) {
                Ok(v) => v,
                Err(code) => return err_code(code),
            }
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if let Err(code) = tbl.instance.write_row(da, ua) {
            return err_code(code);
        }
        if let Err(code) = tbl.instance.write_row(db, ub) {
            return err_code(code);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_table_for_each_pair_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if extra_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let setup = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
        let elem_size = type_size_abi(&host.module, &tbl.elem_ty).map_err(|_| TrapCode::Panic)?;
        let callback = host.module.functions.get(callback_id as usize).ok_or(TrapCode::Panic)?;
        Ok((tbl.instance.len(), tbl.elem_ty.clone(), elem_size as usize, callback.table_callback_handle().is_some()))
    });
    let (len, elem_ty, elem_size, indexed) = match setup {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let (mut buf_a, mut buf_b) = with_host_mut(ctx, |host| {
        (host.alloc_buf_zeroed(elem_size), host.alloc_buf_zeroed(elem_size))
    })
    .unwrap_or_else(|| (AlignedBuf::new_zeroed(elem_size), AlignedBuf::new_zeroed(elem_size)));
    let mut cb_args = Vec::with_capacity((if indexed { 4 } else { 2 }) + extras.len());
    let mut handles = indexed.then(|| {
        with_host_mut(ctx, |host| [host.alloc_buf_zeroed(12), host.alloc_buf_zeroed(12)])
            .unwrap_or_else(|| [AlignedBuf::new_zeroed(12), AlignedBuf::new_zeroed(12)])
    });

    for i in 0..len {
        for j in (i + 1)..len {
            let read_res = with_host_mut(ctx, |host| {
                let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                if let Some(ids) = &mut handles {
                    for (buf, index) in ids.iter_mut().zip([i, j]) {
                        if !write_raw_handle(buf.as_mut_ptr(), tbl.instance.handle_at(index)?) {
                            return Err(TrapCode::Panic);
                        }
                    }
                }
                if elem_size > 0 {
                    let ra = tbl.instance.read_row(i as usize);
                    let rb = tbl.instance.read_row(j as usize);
                    let module = Arc::clone(&host.module);
                    let mut new_nested = Vec::new();
                    let mut next_id = host.next_table_handle;
                    let mut new_nested_cols = Vec::new();
                    let mut next_col_id = host.next_columns_handle;
                    let mut reg_t = |t: &TableInstance| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                        let nid = next_id;
                        next_id += 1;
                        new_nested.push((nid, t.clone(), nt_ty));
                        Ok(nid)
                    };
                    let mut reg_c = |et: &Type, c: &slime_vm::ColumnsInstance| {
                        let cid = next_col_id;
                        next_col_id += 1;
                        new_nested_cols.push((cid, c.clone(), et.clone()));
                        Ok(cid)
                    };
                    marshal_value_with_cols(&module, &elem_ty, &ra, buf_a.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
                    marshal_value_with_cols(&module, &elem_ty, &rb, buf_b.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
                    host.next_table_handle = next_id;
                    host.next_columns_handle = next_col_id;
                    for (nid, nt, nt_ty) in new_nested {
                        insert_buffer_tree(
                            &module,
                            nid,
                            nt,
                            nt_ty,
                            &mut host.next_table_handle,
                            &mut host.next_columns_handle,
                            &mut host.buffers,
                            &mut host.tables,
                            &mut host.columns,
                            &mut host.shadow,
                        )?;
                    }
                    for (cid, nc, n_et) in new_nested_cols {
                        host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
                    }
                }
                Ok(())
            });
            match read_res {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }

            let (sid_a, ep_a, sid_b, ep_b) = with_host_mut(ctx, |host| {
                let (sa, ea) = host.shadow.register_heap(
                    buf_a.guard_id(),
                    buf_a.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                );
                let (sb, eb) = host.shadow.register_heap(
                    buf_b.guard_id(),
                    buf_b.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                );
                (sa, ea, sb, eb)
            })
            .unwrap_or((0, 0, 0, 0));
            cb_args.clear();
            for (n, row) in [&mut buf_a, &mut buf_b].into_iter().enumerate() {
                if let Some(ids) = &mut handles {
                    cb_args.push(ids[n].as_mut_ptr() as u64);
                }
                cb_args.push(row.as_mut_ptr() as u64);
            }
            cb_args.extend_from_slice(&extras);
            let mut ret_dummy = [0u8; 0];
            let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_dummy);
            let can_st = with_host_mut(ctx, |host| {
                let sa = host.check_buf_canary(&buf_a, ep_a);
                let sb = host.check_buf_canary(&buf_b, ep_b);
                host.shadow.retire_heap_many(&[sid_a, sid_b], RetireReason::ScopeExit);
                if sa != 0 { sa } else { sb }
            })
            .unwrap_or(0);
            if can_st != 0 {
                return can_st;
            }
            if status != 0 {
                return status;
            }

            let write_res = with_host_mut(ctx, |host| {
                let ua = if elem_size == 0 {
                    Value::Unit
                } else {
                    unmarshal_value_with_cols(
                        &host.module,
                        &elem_ty,
                        buf_a.as_bytes(),
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )?
                };
                let ub = if elem_size == 0 {
                    Value::Unit
                } else {
                    unmarshal_value_with_cols(
                        &host.module,
                        &elem_ty,
                        buf_b.as_bytes(),
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )?
                };
                let tbl = host
                    .tables
                    .get_mut(&tbl_handle)
                    .ok_or(TrapCode::StaleHandle)?;
                tbl.instance.write_row(i as usize, ua)?;
                tbl.instance.write_row(j as usize, ub)
            });
            match write_res {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
        }
    }
    ok()
}
