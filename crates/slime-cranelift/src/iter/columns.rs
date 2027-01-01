//! Safe Rust host storage and `extern "C"` runtime hooks for handle-free `columns<T>`.
//!
//! Zero `unsafe` code lives in this module; all raw pointer access goes through
//! the audited scoped helpers in [`crate::trampoline`].
use std::collections::HashMap;
use std::sync::Arc;

use slime_mir::{Module, TrapCode, Type};
use slime_vm::Value;

use crate::layout::{
    array_elem_stride, marshal_value, marshal_value_with_cols, type_size_abi,
    unmarshal_value_with_cols, CollectionHandle,
};
use crate::shadow::{
    RegionKind, RetireReason, ShadowVerifier,
};
use crate::trampoline::{
    call_dispatch, with_bytes, with_bytes_mut, with_host_mut, with_u32_slice, with_u64_slice, write_raw_u32, write_raw_u64, AlignedBuf, JitContext,
};
use crate::runtime::*;
use crate::iter::buffer::{fetch_table_with_cols, insert_buffer_tree, Buffer};

use slime_vm::ColumnsInstance;

struct ColBuf {
    buf: AlignedBuf,
    stride: usize,
    len: u32,
    dirty: bool,
    shadow_id: u64,
    shadow_epoch: u64,
}

/// Persistent handle-free `columns<T>` entry owned by [`JitHostState`].
pub(crate) struct HostColumns {
    pub(crate) instance: ColumnsInstance,
    pub(crate) elem_ty: Type,
    col_tys: Vec<Type>,
    /// Optional contiguous ABI mirrors materialized for `ColumnsProject` views.
    col_bufs: Vec<Option<ColBuf>>,
    pub(crate) charged_bytes: u64,
}

impl HostColumns {
    fn requested_bytes(&self, module: &Module) -> u64 {
        self.col_tys.iter()
            .map(|ty| slime_mir::layout::allocation_width(module, ty))
            .fold(0, u64::saturating_add)
            .saturating_mul(u64::from(self.instance.capacity))
    }

    pub(crate) fn new(module: &Module, instance: ColumnsInstance, elem_ty: Type) -> Self {
        let col_tys: Vec<Type> = module
            .soa_columns_for(&elem_ty)
            .into_iter()
            .map(|(_, ty)| ty)
            .collect();
        let col_bufs = (0..col_tys.len()).map(|_| None).collect();
        Self {
            instance,
            elem_ty,
            col_tys,
            col_bufs,
            charged_bytes: 0,
        }
    }

    pub(crate) fn flush_dirty(
        &mut self,
        module: &Module,
        tables: &HashMap<u64, HostTable>,
        buffers: &HashMap<u64, Buffer>,
        columns: &HashMap<u64, HostColumns>,
    ) -> Result<(), TrapCode> {
        self.flush_dirty_mode(module, tables, buffers, columns, true)
    }

    fn flush_dirty_mode(
        &mut self,
        module: &Module,
        tables: &HashMap<u64, HostTable>,
        buffers: &HashMap<u64, Buffer>,
        columns: &HashMap<u64, HostColumns>,
        clear_dirty: bool,
    ) -> Result<(), TrapCode> {
        for (ci, slot) in self.col_bufs.iter_mut().enumerate() {
            let Some(col) = slot.as_ref() else {
                continue;
            };
            if !col.dirty {
                continue;
            }
            let cty = &self.col_tys[ci];
            let stride = col.stride;
            let len = col.len.min(self.instance.len) as usize;
            let bytes = col.buf.as_bytes();
            for row in 0..len {
                let start = row * stride;
                let end = start + stride;
                let slice = bytes.get(start..end).ok_or(TrapCode::Panic)?;
                let val = unmarshal_value_with_cols(
                    module,
                    cty,
                    slice,
                    &|id| fetch_table_with_cols(module, id, buffers, tables, columns),
                    &|id| columns.get(&id).map(|c| c.instance.clone()),
                )?;
                self.instance.columns[ci].set(row, val)?;
            }
            if clear_dirty {
                if let Some(s) = slot.as_mut() {
                    s.dirty = false;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn verify_canaries(&self, shadow: &mut ShadowVerifier, module: &Module) -> u32 {
        for col in self.col_bufs.iter().flatten() {
            if let Err(off) = col.buf.verify_canary() {
                return shadow.record_canary_error(
                    module,
                    col.buf.as_bytes().as_ptr() as usize,
                    col.buf.byte_len(),
                    col.shadow_epoch,
                    off,
                );
            }
        }
        0
    }

    pub(crate) fn invalidate_bufs(
        &mut self,
        shadow: &mut ShadowVerifier,
        module: &Module,
        reason: RetireReason,
    ) -> u32 {
        let mut status = 0;
        for slot in &mut self.col_bufs {
            if let Some(col) = slot.take() {
                if let Err(off) = col.buf.verify_canary() {
                    let st = shadow.record_canary_error(
                        module,
                        col.buf.as_bytes().as_ptr() as usize,
                        col.buf.byte_len(),
                        col.shadow_epoch,
                        off,
                    );
                    if status == 0 {
                        status = st;
                    }
                }
                shadow.retire_heap(col.shadow_id, reason);
            }
        }
        status
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_col(
        &mut self,
        module: &Module,
        ci: usize,
        mutable: bool,
        tables: &mut HashMap<u64, HostTable>,
        buffers: &mut HashMap<u64, Buffer>,
        next_table_handle: &mut u64,
        columns: &mut HashMap<u64, HostColumns>,
        next_columns_handle: &mut u64,
        shadow: &mut ShadowVerifier,
    ) -> Result<u64, TrapCode> {
        if ci >= self.col_tys.len() {
            return Err(TrapCode::Panic);
        }
        if let Some(prev) = self.col_bufs[ci].take() {
            if let Err(off) = prev.buf.verify_canary() {
                shadow.record_canary_error(
                    module,
                    prev.buf.as_bytes().as_ptr() as usize,
                    prev.buf.byte_len(),
                    prev.shadow_epoch,
                    off,
                );
            }
            shadow.retire_heap(prev.shadow_id, RetireReason::Realloc);
        }
        let cty = self.col_tys[ci].clone();
        let stride = array_elem_stride(module, &cty).ok_or(TrapCode::Panic)? as usize;
        let len = self.instance.len;
        let bytes_len = stride.checked_mul(len as usize).ok_or(TrapCode::OutOfMemory)?;
        let guard_id = shadow.next_guard_id();
        let mut buf =
            AlignedBuf::try_new_zeroed_for(bytes_len, guard_id).ok_or(TrapCode::OutOfMemory)?;
        for row in 0..(len as usize) {
            let val = self.instance.columns[ci].get(row);
            let start = row * stride;
            let end = start + stride;
            let mut new_tables = Vec::new();
            let mut new_cols = Vec::new();
            let mut nid = *next_table_handle;
            let mut cid = *next_columns_handle;
            marshal_value_with_cols(
                module,
                &cty,
                &val,
                &mut buf.as_bytes_mut()[start..end],
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(module, t.table_id)?;
                    let id = nid;
                    nid += 1;
                    new_tables.push((id, t.clone(), nt_ty));
                    Ok(id)
                },
                &mut |et, c| {
                    let id = cid;
                    cid += 1;
                    new_cols.push((id, c.clone(), et.clone()));
                    Ok(id)
                },
            )?;
            *next_table_handle = nid;
            *next_columns_handle = cid;
            for (id, nt, nt_ty) in new_tables {
                insert_buffer_tree(
                    module,
                    id,
                    nt,
                    nt_ty,
                    next_table_handle,
                    next_columns_handle,
                    buffers,
                    tables,
                    columns,
                    shadow,
                )?;
            }
            for (id, nc, n_et) in new_cols {
                columns.insert(id, HostColumns::new(module, nc, n_et));
            }
        }
        let ptr = buf.as_mut_ptr() as u64;
        let (shadow_id, shadow_epoch) = shadow.register_heap(
            guard_id,
            ptr as usize,
            bytes_len,
            RegionKind::ColumnData,
            mutable,
            true,
        );
        self.col_bufs[ci] = Some(ColBuf {
            buf,
            stride,
            len,
            dirty: mutable,
            shadow_id,
            shadow_epoch,
        });
        Ok(ptr)
    }
}

fn cols_elem_spec(module: &Module, elem_type_id: u32) -> Result<TableElemSpec, TrapCode> {
    let tt = module
        .table_types
        .get(elem_type_id as usize)
        .ok_or(TrapCode::Panic)?;
    let sid = match tt.elem_ty {
        Type::Struct(sid) => Some(sid),
        _ => None,
    };
    Ok((sid, module.soa_columns_for(&tt.elem_ty), tt.elem_ty.clone()))
}

pub(crate) extern "C" fn rt_columns_new(
    ctx: *mut JitContext,
    elem_type_id: u32,
    cap: u32,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Ok((sid, col_specs, elem_ty)) = cols_elem_spec(&host.module, elem_type_id) else {
            return err_code(TrapCode::Panic);
        };
        if let Err(st) = host.shadow_check_write(out_ptr, 8) {
            return st;
        }
        let charged = if cap > 0 && host.memory_budget.is_active() {
            let row = col_specs
                .iter()
                .map(|(_, ty)| type_size_abi(&host.module, ty).unwrap_or(8) as u64)
                .fold(0u64, u64::saturating_add);
            let Ok(bytes) = crate::limits::checked_alloc_bytes(cap as u64, row) else {
                return err_code(TrapCode::OutOfMemory);
            };
            if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, bytes) {
                return err_code(code);
            }
            bytes
        } else {
            0
        };
        let instance = match ColumnsInstance::try_new(sid, col_specs, cap) {
            Ok(inst) => inst,
            Err(code) => {
                host.memory_budget.release(charged);
                return err_code(code);
            }
        };
        let id = host.next_columns_handle;
        let mut entry = HostColumns::new(&host.module, instance, elem_ty);
        entry.charged_bytes = charged;
        if !write_raw_u64(out_ptr, id) {
            host.memory_budget.release(charged);
            return err_code(TrapCode::Panic);
        }
        host.next_columns_handle += 1;
        if cap > 0 {
            host.record_alloc(entry.requested_bytes(&host.module));
        }
        host.columns.insert(id, entry);
        if let Some(trace) = &mut host.collection_trace {
            trace.create(CollectionHandle::Columns(id));
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_drop_columns(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| host.release_collections([CollectionHandle::Columns(handle)], true))
        .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_len(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_ptr, 4) {
            return st;
        }
        let Some(cols) = host.columns.get(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if write_raw_u32(out_ptr, cols.instance.len()) { ok() } else { err_code(TrapCode::Panic) }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_cap(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_ptr, 4) {
            return st;
        }
        let Some(cols) = host.columns.get(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if write_raw_u32(out_ptr, cols.instance.capacity) { ok() } else { err_code(TrapCode::Panic) }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_reserve(
    ctx: *mut JitContext,
    handle: u64,
    additional: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let was_backed = cols.instance.capacity != 0;
        let mut can_st = 0;
        let mut charged = 0u64;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            if host.memory_budget.is_active() && additional > 0 {
                let needed = cols.instance.len().checked_add(additional).ok_or(TrapCode::IntegerOverflow)?;
                if needed > cols.instance.capacity {
                    let new_cap = cols
                        .instance
                        .capacity
                        .checked_mul(2)
                        .map_or(needed, |t| t.max(needed));
                    let grow = (new_cap - cols.instance.capacity) as u64;
                    let row = cols
                        .col_tys
                        .iter()
                        .map(|ty| type_size_abi(&module, ty).unwrap_or(8) as u64)
                        .fold(0u64, u64::saturating_add);
                    let bytes = crate::limits::checked_alloc_bytes(grow, row).map_err(|_| TrapCode::OutOfMemory)?;
                    crate::limits::charge_host_memory(&mut host.memory_budget, bytes)?;
                    charged = bytes;
                }
            }
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Realloc);
            cols.instance.reserve(additional)
        });
        let did_alloc = matches!(res, Ok(true));
        if did_alloc {
            cols.charged_bytes = cols.charged_bytes.saturating_add(charged);
        } else {
            host.memory_budget.release(charged);
        }
        if can_st == 0 && did_alloc {
            host.free_count += u64::from(was_backed);
            host.record_alloc(cols.requested_bytes(&module));
        }
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        match res {
            Ok(_) => ok(),
            Err(code) => err_code(code),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_clear(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Shrink);
        cols.instance.clear();
        host.columns.insert(handle, cols);
        if can_st != 0 { can_st } else { ok() }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_push(
    ctx: *mut JitContext,
    handle: u64,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let elem_ty = cols.elem_ty.clone();
        let was_backed = cols.instance.capacity != 0;
        let mut can_st = 0;
        let mut charged = 0u64;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            let val = if val_len == 0 {
                Value::Unit
            } else {
                with_bytes(val_ptr, val_len as usize, |b| {
                    unmarshal_value_with_cols(
                        &module,
                        &elem_ty,
                        b,
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )
                })
                .ok_or(TrapCode::Panic)??
            };
            if host.memory_budget.is_active()
                && cols.instance.len() >= cols.instance.capacity
                && !cols.col_tys.is_empty()
            {
                let cap = cols.instance.capacity;
                let new_cap = if cap == 0 {
                    4
                } else {
                    cap.checked_mul(2).ok_or(TrapCode::OutOfMemory)?
                };
                let grow = (new_cap - cap) as u64;
                let row = cols
                    .col_tys
                    .iter()
                    .map(|ty| type_size_abi(&module, ty).unwrap_or(8) as u64)
                    .fold(0u64, u64::saturating_add);
                let bytes = crate::limits::checked_alloc_bytes(grow, row).map_err(|_| TrapCode::OutOfMemory)?;
                crate::limits::charge_host_memory(&mut host.memory_budget, bytes)?;
                charged = bytes;
            }
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Realloc);
            cols.instance.push(val)
        });
        let did_alloc = matches!(res, Ok(true));
        if did_alloc {
            cols.charged_bytes = cols.charged_bytes.saturating_add(charged);
        } else {
            host.memory_budget.release(charged);
        }
        if can_st == 0 && did_alloc {
            host.free_count += u64::from(was_backed);
            host.record_alloc(cols.requested_bytes(&module));
        }
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        match res {
            Ok(_) => ok(),
            Err(code) => err_code(code),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_try_push(
    ctx: *mut JitContext,
    handle: u64,
    val_ptr: *const u8,
    val_len: u32,
    result_enum: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
            return st;
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let elem_ty = cols.elem_ty.clone();
        let mut can_st = 0;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            let val = if val_len == 0 {
                Value::Unit
            } else {
                with_bytes(val_ptr, val_len as usize, |b| {
                    unmarshal_value_with_cols(
                        &module,
                        &elem_ty,
                        b,
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )
                })
                .ok_or(TrapCode::Panic)??
            };
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Realloc);
            cols.instance.try_push(val)
        });
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        let pushed = match res {
            Ok(p) => p,
            Err(code) => return err_code(code),
        };
        let eid = slime_mir::EnumId(result_enum);
        let Some(edef) = module.enums.get(eid.index()) else {
            return err_code(TrapCode::Panic);
        };
        let (variant, payload) = if pushed {
            (0u32, vec![Value::Unit])
        } else {
            let ep = edef
                .variants
                .get(1)
                .map(|v| v.payload.iter().map(|t| default_val(&module, t)).collect())
                .unwrap_or_default();
            (1u32, ep)
        };
        let ev = Value::Enum { id: eid, variant, payload };
        match with_bytes_mut(out_ptr, out_len as usize, |dst| {
            marshal_value(&module, &Type::Enum(eid), &ev, dst, &mut |_| Err(TrapCode::Panic))
        }) {
            Some(Ok(())) => ok(),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_get_at(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
            return st;
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let res = cols
            .flush_dirty(&module, &host.tables, &host.buffers, &host.columns)
            .and_then(|()| cols.instance.get_at(idx));
        let elem_ty = cols.elem_ty.clone();
        let len = cols.instance.len();
        host.columns.insert(handle, cols);
        let val = match res {
            Ok(v) => v,
            Err(code) => {
                if code == TrapCode::OutOfBounds {
                    host.record_rt_trap_ops(slime_mir::TrapOperandKind::Bounds, idx as u64, len as u64, None);
                }
                return err_code(code);
            }
        };
        marshal_removed(host, &elem_ty, &val, out_ptr, out_len)
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_set_at(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let elem_ty = cols.elem_ty.clone();
        let mut can_st = 0;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            let val = if val_len == 0 {
                Value::Unit
            } else {
                with_bytes(val_ptr, val_len as usize, |b| {
                    unmarshal_value_with_cols(
                        &module,
                        &elem_ty,
                        b,
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )
                })
                .ok_or(TrapCode::Panic)??
            };
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Realloc);
            cols.instance.set_at(idx, val)
        });
        let len = cols.instance.len();
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        match res {
            Ok(()) => ok(),
            Err(code) => {
                if code == TrapCode::OutOfBounds {
                    host.record_rt_trap_ops(slime_mir::TrapOperandKind::Bounds, idx as u64, len as u64, None);
                }
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

fn marshal_removed(
    host: &mut JitHostState,
    elem_ty: &Type,
    val: &Value,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    if out_len == 0 || out_ptr.is_null() {
        return ok();
    }
    if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
        return st;
    }
    let module = Arc::clone(&host.module);
    let mut new_tables = Vec::new();
    let mut new_cols = Vec::new();
    let mut next_id = host.next_table_handle;
    let mut next_col_id = host.next_columns_handle;
    let marshalled = with_bytes_mut(out_ptr, out_len as usize, |dst| {
        marshal_value_with_cols(
            &module,
            elem_ty,
            val,
            dst,
            &mut |t| {
                let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                let nid = next_id;
                next_id += 1;
                new_tables.push((nid, t.clone(), nt_ty));
                Ok(nid)
            },
            &mut |et, c| {
                let cid = next_col_id;
                next_col_id += 1;
                new_cols.push((cid, c.clone(), et.clone()));
                Ok(cid)
            },
        )
    });
    match marshalled {
        Some(Ok(())) => host
            .commit_nested_handles(next_id, new_tables, next_col_id, new_cols)
            .map_or_else(err_code, |()| ok()),
        Some(Err(code)) => err_code(code),
        None => err_code(TrapCode::Panic),
    }
}

pub(crate) extern "C" fn rt_columns_pop(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let mut can_st = 0;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Shrink);
            cols.instance.pop()
        });
        let elem_ty = cols.elem_ty.clone();
        let len = cols.instance.len();
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        match res {
            Ok(val) => marshal_removed(host, &elem_ty, &val, out_ptr, out_len),
            Err(code) => {
                if code == TrapCode::OutOfBounds {
                    host.record_rt_trap_ops(slime_mir::TrapOperandKind::Bounds, 0, len as u64, None);
                }
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_remove(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    columns_remove_impl(ctx, handle, idx, false, out_ptr, out_len)
}

pub(crate) extern "C" fn rt_columns_swap_remove(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    columns_remove_impl(ctx, handle, idx, true, out_ptr, out_len)
}

fn columns_remove_impl(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    swap: bool,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let mut can_st = 0;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Shrink);
            if swap {
                cols.instance.swap_remove(idx)
            } else {
                cols.instance.remove_stable(idx)
            }
        });
        let elem_ty = cols.elem_ty.clone();
        let len = cols.instance.len();
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return can_st;
        }
        match res {
            Ok(val) => marshal_removed(host, &elem_ty, &val, out_ptr, out_len),
            Err(code) => {
                if code == TrapCode::OutOfBounds {
                    host.record_rt_trap_ops(slime_mir::TrapOperandKind::Bounds, idx as u64, len as u64, None);
                }
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_retain_mut(
    ctx: *mut JitContext,
    handle: u64,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if extra_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8).err().unwrap_or(0)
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
        let module = Arc::clone(&host.module);
        let mut cols = host.columns.remove(&handle).ok_or(TrapCode::StaleHandle)?;
        let mut can_st = 0;
        let res = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns).and_then(|()| {
            can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Shrink);
            let elem_size = type_size_abi(&module, &cols.elem_ty).map_err(|_| TrapCode::Panic)?;
            Ok((cols.instance.len(), cols.elem_ty.clone(), elem_size as usize))
        });
        host.columns.insert(handle, cols);
        if can_st != 0 {
            return Ok(None);
        }
        res.map(Some)
    });
    let (orig_len, elem_ty, elem_size) = match setup {
        Some(Ok(Some(v))) => v,
        Some(Ok(None)) => return crate::shadow::JIT_VERIFY_TRAP_CODE,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut keep = Vec::with_capacity(orig_len as usize);
    let mut row_buf = with_host_mut(ctx, |host| host.alloc_buf_zeroed(elem_size))
        .unwrap_or_else(|| AlignedBuf::new_zeroed(elem_size));
    let mut cb_args = Vec::with_capacity(1 + extras.len());

    for idx in 0..orig_len {
        let read_res = with_host_mut(ctx, |host| {
            let cols = host.columns.get(&handle).ok_or(TrapCode::StaleHandle)?;
            let row = cols.instance.read_row(idx as usize);
            if elem_size > 0 {
                let module = Arc::clone(&host.module);
                let mut new_nested = Vec::new();
                let mut new_nested_cols = Vec::new();
                let mut next_id = host.next_table_handle;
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
            let cols = host.columns.get_mut(&handle).ok_or(TrapCode::StaleHandle)?;
            cols.instance.write_row(idx as usize, updated)
        });
        match write_res {
            Some(Ok(())) => {}
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        }
        keep.push(ret_byte[0] != 0);
    }

    with_host_mut(ctx, |host| {
        let Some(cols) = host.columns.get_mut(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        cols.instance.compact_by_mask(&keep);
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn rt_columns_with_at(
    ctx: *mut JitContext,
    handle: u64,
    idx: u32,
    id_ptr: *const u8,
    mutable: u32,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    let is_mut = mutable != 0;
    let row_id = if id_ptr.is_null() {
        None
    } else {
        if let Some(Err(st)) = with_host_mut(ctx, |host| host.shadow_check_read(id_ptr, 12)) {
            return st;
        }
        let Some(id) = crate::trampoline::read_raw_handle(id_ptr) else {
            return err_code(TrapCode::Panic);
        };
        Some(id)
    };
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
    if out_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_write(out_ptr, out_len as usize)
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
    let mut temp_tables = Vec::new();
    let mut temp_cols = Vec::new();
    let setup = with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        let (row, elem_ty, elem_size) = if let Some(id) = row_id {
            host.flush_table_borrows(Some(handle))?;
            host.drop_pending_for(handle, None);
            let tbl = host.tables.get(&handle).ok_or(TrapCode::StaleHandle)?;
            let size = type_size_abi(&module, &tbl.elem_ty).map_err(|_| TrapCode::Panic)?;
            (tbl.instance.get(id)?, tbl.elem_ty.clone(), size as usize)
        } else {
            let mut cols = host.columns.remove(&handle).ok_or(TrapCode::StaleHandle)?;
            let mut can_st = 0;
            let res = cols
                .flush_dirty(&module, &host.tables, &host.buffers, &host.columns)
                .and_then(|()| {
                    if idx >= cols.instance.len() {
                        return Err(TrapCode::OutOfBounds);
                    }
                    if is_mut {
                        can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Shrink);
                    }
                    let elem_size = type_size_abi(&module, &cols.elem_ty).map_err(|_| TrapCode::Panic)?;
                    Ok((cols.instance.read_row(idx as usize), cols.elem_ty.clone(), elem_size as usize))
                });
            host.columns.insert(handle, cols);
            if can_st != 0 {
                return Ok(None);
            }
            res?
        };
        let mut row_buf = host.alloc_buf_zeroed(elem_size);
        if elem_size > 0 {
            let mut new_nested = Vec::new();
            let mut new_nested_cols = Vec::new();
            let mut next_id = host.next_table_handle;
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
                    temp_tables.push(nid);
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    temp_cols.push(cid);
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )?;
            host.commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols)?;
        }
        let (row_sid, row_epoch) = host.shadow.register_heap(
            row_buf.guard_id(),
            row_buf.as_mut_ptr() as usize,
            elem_size,
            RegionKind::TableRowBorrow,
            is_mut,
            true,
        );
        Ok(Some((row_buf, elem_ty, elem_size, row_sid, row_epoch)))
    });
    let (mut row_buf, elem_ty, elem_size, row_sid, row_epoch) = match setup {
        Some(Ok(Some(v))) => v,
        Some(Ok(None)) => return crate::shadow::JIT_VERIFY_TRAP_CODE,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut cb_args = Vec::with_capacity(1 + extras.len());
    cb_args.push(row_buf.as_mut_ptr() as u64);
    cb_args.extend_from_slice(&extras);
    let mut ret_buf = vec![0u8; out_len as usize];
    let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_buf);

    let finish = with_host_mut(ctx, |host| {
        let can_st = host.check_buf_canary(&row_buf, row_epoch);
        host.shadow.retire_heap(row_sid, RetireReason::ScopeExit);
        if can_st != 0 {
            for nid in &temp_tables {
                host.tables.remove(nid);
                host.buffers.remove(nid);
            }
            for cid in &temp_cols {
                host.columns.remove(cid);
            }
            return can_st;
        }
        if status != 0 {
            for nid in &temp_tables {
                host.tables.remove(nid);
                host.buffers.remove(nid);
            }
            for cid in &temp_cols {
                host.columns.remove(cid);
            }
            return status;
        }
        if is_mut {
            let write_res = (|| -> Result<(), TrapCode> {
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
                if let Some(id) = row_id {
                    let table = host.tables.get_mut(&handle).ok_or(TrapCode::StaleHandle)?;
                    table.instance.set(id, updated)
                } else {
                    let cols = host.columns.get_mut(&handle).ok_or(TrapCode::StaleHandle)?;
                    cols.instance.write_row(idx as usize, updated)
                }
            })();
            for nid in &temp_tables {
                host.tables.remove(nid);
                host.buffers.remove(nid);
            }
            for cid in &temp_cols {
                host.columns.remove(cid);
            }
            if let Err(code) = write_res {
                return err_code(code);
            }
        } else {
            for nid in &temp_tables {
                host.tables.remove(nid);
                host.buffers.remove(nid);
            }
            for cid in &temp_cols {
                host.columns.remove(cid);
            }
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic));
    if finish != 0 {
        return finish;
    }
    if out_len > 0
        && !crate::trampoline::with_bytes_mut(out_ptr, out_len as usize, |dst| {
            dst.copy_from_slice(&ret_buf);
        })
        .is_some()
    {
        return err_code(TrapCode::Panic);
    }
    ok()
}

pub(crate) extern "C" fn rt_columns_project(
    ctx: *mut JitContext,
    handle: u64,
    fields_ptr: *const u32,
    fields_len: u32,
    mutable: u32,
    out_ptr: *mut u8,
) -> u32 {
    if fields_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(fields_ptr.cast::<u8>(), fields_len as usize * 4)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(fields) = with_u32_slice(fields_ptr, fields_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        let byte_len = (fields.len() + 1) * 8;
        if let Err(st) = host.shadow_check_write(out_ptr, byte_len) {
            return st;
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let is_mut = mutable != 0;
        let len = cols.instance.len();
        let mut ptrs = Vec::with_capacity(fields.len());
        // Keep `dirty` set on sibling columns: another live disjoint mutable view
        // (e.g. `integrate(mut c.project(pos), c.project(vel))`) has not written yet.
        let res = cols
            .flush_dirty_mode(&module, &host.tables, &host.buffers, &host.columns, false)
            .and_then(|()| {
                for &fi in &fields {
                    let p = cols.materialize_col(
                        &module,
                        fi as usize,
                        is_mut,
                        &mut host.tables,
                        &mut host.buffers,
                        &mut host.next_table_handle,
                        &mut host.columns,
                        &mut host.next_columns_handle,
                        &mut host.shadow,
                    )?;
                    ptrs.push(p);
                }
                Ok(())
            });
        host.columns.insert(handle, cols);
        if let Err(code) = res {
            return err_code(code);
        }
        with_bytes_mut(out_ptr, byte_len, |dst| {
            for (i, &p) in ptrs.iter().enumerate() {
                dst[i * 8..(i + 1) * 8].copy_from_slice(&p.to_ne_bytes());
            }
            let off = fields.len() * 8;
            dst[off..off + 8].copy_from_slice(&u64::from(len).to_ne_bytes());
            ok()
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic))
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_table_into_columns(
    ctx: *mut JitContext,
    tbl_handle: u64,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        host.drop_pending_for(tbl_handle, None);
        let Some(tbl) = host.tables.remove(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let mut entry = HostColumns::new(&host.module, tbl.instance.into_columns(), tbl.elem_ty);
        entry.charged_bytes = tbl.charged_bytes;
        let id = host.next_columns_handle;
        if let Err(st) = host.shadow_check_write(out_ptr, 8) {
            host.memory_budget.release(entry.charged_bytes);
            return st;
        }
        if !write_raw_u64(out_ptr, id) {
            host.memory_budget.release(entry.charged_bytes);
            return err_code(TrapCode::Panic);
        }
        host.next_columns_handle += 1;
        host.columns.insert(id, entry);
        if let Some(trace) = &mut host.collection_trace {
            trace.convert(CollectionHandle::Table(tbl_handle), CollectionHandle::Columns(id));
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_columns_into_table(
    ctx: *mut JitContext,
    cols_handle: u64,
    table_id: u32,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_ptr, 8) {
            return st;
        }
        let module = Arc::clone(&host.module);
        let Some(mut cols) = host.columns.remove(&cols_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if let Err(code) = cols.flush_dirty(&module, &host.tables, &host.buffers, &host.columns) {
            host.columns.insert(cols_handle, cols);
            return err_code(code);
        }
        let can_st = cols.invalidate_bufs(&mut host.shadow, &module, RetireReason::Freed);
        if can_st != 0 {
            host.memory_budget.release(cols.charged_bytes);
            return can_st;
        }
        let mut tbl = cols.instance.into_table(table_id);
        let id = host.next_table_handle;
        host.next_table_handle += 1;
        if !crate::iter::buffer::is_buffer(&module, table_id) {
            tbl.arena_id = id as u32;
        }
        if tbl.capacity.max(tbl.len()) > 0 {
            // Conversion moves the columns and allocates only slot metadata.
            host.record_alloc(u64::from(tbl.capacity) * 16);
        }
        if !write_raw_u64(out_ptr, id) {
            host.memory_budget.release(cols.charged_bytes);
            return err_code(TrapCode::Panic);
        }
        host.tables.insert(id, HostTable {
            instance: tbl,
            elem_ty: cols.elem_ty,
            charged_bytes: cols.charged_bytes,
        });
        if let Some(trace) = &mut host.collection_trace {
            trace.convert(CollectionHandle::Columns(cols_handle), CollectionHandle::Table(id));
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

fn default_val(module: &Module, ty: &Type) -> Value {
    match ty {
        Type::Unit => Value::Unit,
        Type::Bool => Value::Bool(false),
        Type::I32 => Value::I32(0),
        Type::I64 => Value::I64(0),
        Type::U32 => Value::U32(0),
        Type::U64 => Value::U64(0),
        Type::F32 => Value::F32(0.0),
        Type::F64 => Value::F64(0.0),
        Type::Vec2 => Value::Vec2([0.0; 2]),
        Type::Vec3 => Value::Vec3([0.0; 3]),
        Type::Vec4 => Value::Vec4([0.0; 4]),
        Type::Mat4 => Value::Mat4([0.0; 16]),
        Type::Struct(sid) => {
            let fields = module.structs[sid.index()]
                .fields
                .iter()
                .map(|f| default_val(module, &f.ty))
                .collect();
            Value::Struct { id: *sid, fields }
        }
        _ => Value::Unit,
    }
}
