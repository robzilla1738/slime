//! Synchronize only slot transfers. User code executes outside this lock.
//! The host owning a slot can change between calls, so move the complete
//! collection tree, including nested buffer handles, across the boundary.
use slime_mir::{HandleOp, MirIntrinsic, Type};

use super::*;

pub(crate) extern "C" fn rt_handle_slot(
    ctx: *mut JitContext,
    fid: u32,
    key: u64,
    slot: *mut u8,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| match exchange(host, fid, key, slot) {
        Ok(value) if write_raw_u64(out, value) => 0,
        Ok(_) => TrapCode::Panic as u32,
        Err(status) => status,
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn exchange(host: &mut JitHostState, fid: u32, key: u64, slot: *mut u8) -> Result<u64, u32> {
    let invalid = TrapCode::Panic as u32;
    let stub = host.module.functions.get(fid as usize).ok_or(invalid)?;
    let Some(MirIntrinsic::HandleSlot { op, tag }) = stub.intrinsic else {
        return Err(invalid);
    };
    let Type::Ref { inner, .. } = &stub.locals[1].ty else {
        return Err(invalid);
    };
    let ty = inner.as_ref().clone();
    let size = crate::layout::type_size_abi(&host.module, &ty).map_err(|_| invalid)?;
    let present = with_bytes(slot, 4, |v| v == 1u32.to_le_bytes()).ok_or(invalid)?;
    let bytes = u64::from(size) + 24;
    let sync = Arc::clone(&host.sync);
    let mut registry = sync.typed_handles.lock().unwrap_or_else(|e| e.into_inner());
    registry.exchange(op, tag, key, present, |stored, spare| {
        if op.deposits() {
            let mut data = std::mem::take(spare);
            if data.try_reserve_exact(size as usize).is_err() {
                return Ok(false);
            }
            if op == HandleOp::Publish && host.memory_budget.try_charge(bytes).is_err() {
                return Ok(false);
            }
            with_bytes(slot, size as usize, |v| data.extend_from_slice(v)).ok_or(invalid)?;
            *stored = Some(channels::detach_owned_item(host, ty, data, false)?);
            with_bytes_mut(slot, size as usize, |v| v.fill(0)).ok_or(invalid)?;
            if op == HandleOp::Publish {
                host.record_alloc(bytes);
            }
        } else {
            let item = stored.as_ref().ok_or(invalid)?;
            if item.bytes.len() != size as usize
                || item.transfer.as_ref().is_some_and(|t| t.elem_ty != ty)
            {
                return Ok(false);
            }
            let mut item = stored.take().ok_or(invalid)?;
            let status = channels::attach_owned_item(host, &mut item, slot, size, false);
            if status != 0 {
                return Err(status);
            }
            item.bytes.clear();
            *spare = item.bytes;
            if op == HandleOp::Retire {
                host.memory_budget.release(bytes);
                host.free_count += 1;
            }
        }
        Ok(true)
    })
}
