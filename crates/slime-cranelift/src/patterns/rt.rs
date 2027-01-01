
use slime_mir::TrapCode;

use crate::layout::{
    array_elem_stride, type_size_abi, write_default_bytes, CollectionHandle,
};
use crate::shadow::{
    RegionKind, RetireReason,
};
use crate::trampoline::{
    with_host_mut, write_raw_u64, AlignedBuf, JitContext,
};
use crate::runtime::*;

pub(crate) extern "C" fn rt_alloc(ctx: *mut JitContext, type_idx: u32, count: u32, out_ptr: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(ty) = host.read_type(type_idx as usize).cloned() else {
            return err_code(TrapCode::Panic);
        };
        let Ok(elem_size) = type_size_abi(&host.module, &ty) else {
            return err_code(TrapCode::Panic);
        };
        let stride = if count <= 1 {
            elem_size
        } else {
            let Some(s) = array_elem_stride(&host.module, &ty) else {
                return err_code(TrapCode::Panic);
            };
            s
        };
        let total = if count == 0 {
            // Allocate 1 byte sentinel slot so unique pointer tracking works cleanly.
            1usize
        } else {
            let Some(bytes) = stride.checked_mul(count) else {
                return err_code(TrapCode::OutOfMemory);
            };
            (bytes as usize).max(1)
        };
        let charged = if host.memory_budget.is_active() {
            total as u64
        } else {
            0
        };
        if charged > 0 {
            if let Err(code) = crate::limits::charge_host_memory(&mut host.memory_budget, charged) {
                return err_code(code);
            }
        }
        let guard_id = host.shadow.next_guard_id();
        let Some(mut buf) = AlignedBuf::try_new_zeroed_for(total, guard_id) else {
            host.memory_budget.release(charged);
            return err_code(TrapCode::OutOfMemory);
        };
        {
            let bytes = buf.as_bytes_mut();
            if count <= 1 {
                if elem_size > 0
                    && write_default_bytes(&host.module, &ty, &mut bytes[..elem_size as usize])
                        .is_err()
                {
                    host.memory_budget.release(charged);
                    return err_code(TrapCode::Panic);
                }
            } else {
                let s = stride as usize;
                let e = elem_size as usize;
                for i in 0..(count as usize) {
                    if e > 0
                        && write_default_bytes(&host.module, &ty, &mut bytes[i * s..i * s + e])
                            .is_err()
                    {
                        host.memory_budget.release(charged);
                        return err_code(TrapCode::Panic);
                    }
                }
            }
        }
        let ptr_addr = buf.as_mut_ptr() as usize;
        if let Err(st) = host.shadow_check_write(out_ptr, 8) {
            host.memory_budget.release(charged);
            return st;
        }
        if !write_raw_u64(out_ptr, ptr_addr as u64) {
            host.memory_budget.release(charged);
            return err_code(TrapCode::Panic);
        }
        let (sid, epoch) = host.shadow.register_heap(
            guard_id,
            ptr_addr,
            total,
            RegionKind::HeapCell,
            true,
            true,
        );
        let id = host.next_heap_id;
        host.next_heap_id += 1;
        host.heap_cells.insert(id, (buf, sid, epoch));
        host.heap_by_ptr.insert(ptr_addr, id);
        if charged > 0 {
            host.heap_charged.insert(id, charged);
        }
        host.record_alloc(total as u64);
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_drop_table(ctx: *mut JitContext, tbl_handle: u64) -> u32 {
    if tbl_handle == 0 {
        return ok();
    }
    with_host_mut(ctx, |host| host.release_collections([CollectionHandle::Table(tbl_handle)], true))
        .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_drop_heap_ptr(ctx: *mut JitContext, ptr: u64) -> u32 {
    if ptr == 0 {
        return ok();
    }
    with_host_mut(ctx, |host| {
        if let Some(id) = host.heap_by_ptr.remove(&(ptr as usize)) {
            if let Some((buf, sid, epoch)) = host.heap_cells.remove(&id) {
                if let Some(charged) = host.heap_charged.remove(&id) {
                    host.memory_budget.release(charged);
                }
                let can_st = host.check_buf_canary(&buf, epoch);
                host.shadow.retire_heap(sid, RetireReason::Freed);
                host.drop_count += 1;
                host.free_count += 1;
                if can_st != 0 {
                    return can_st;
                }
            }
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
