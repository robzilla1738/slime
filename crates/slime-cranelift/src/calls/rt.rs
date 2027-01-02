use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::{TrapCode, TrapOperandKind, Type};
use slime_vm::Value;

use crate::layout::{
    array_elem_stride, marshal_value_with_cols, type_size_abi,
    unmarshal_value_with_cols,
};
use crate::shadow::{
    RegionKind, RetireReason,
};
use crate::trampoline::{
    read_arg_bytes, with_bytes, with_bytes_mut, with_host_mut,
    with_str, with_u32_slice, with_u64_slice, write_raw_u32, write_raw_u64, AlignedBuf, JitContext,
};
use crate::runtime::*;

#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn rt_capability_call(
    ctx: *mut JitContext,
    cap_ptr: *const u8,
    cap_len: u32,
    method_ptr: *const u8,
    method_len: u32,
    arg_types_ptr: *const u32,
    arg_vals_ptr: *const u64,
    arg_count: u32,
    ret_type_idx: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    if arg_count > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(arg_vals_ptr.cast::<u8>(), arg_count as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(cap) = with_str(cap_ptr, cap_len as usize, str::to_string) else {
        return err_code(TrapCode::Panic);
    };
    let Some(method) = with_str(method_ptr, method_len as usize, str::to_string) else {
        return err_code(TrapCode::Panic);
    };
    let Some(arg_type_ids) = with_u32_slice(arg_types_ptr, arg_count as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let Some(arg_raws) = with_u64_slice(arg_vals_ptr, arg_count as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };

    with_host_mut(ctx, |host| {
        let mut vals = Vec::with_capacity(arg_count as usize);
        let mut slice_ptrs: Vec<Option<(*mut u8, usize, usize)>> = Vec::with_capacity(arg_count as usize);
        for (&tid, &raw) in arg_type_ids.iter().zip(arg_raws.iter()) {
            let Some(ty) = host.read_type(tid as usize).cloned() else {
                return err_code(TrapCode::Panic);
            };
            let mut sptr = None;
            let v = match ty {
                Type::Unit => Value::Unit,
                Type::Bool => Value::Bool(raw != 0),
                Type::I32 => Value::I32(raw as u32 as i32),
                Type::U32 => Value::U32(raw as u32),
                Type::I64 => Value::I64(raw as i64),
                Type::U64 => Value::U64(raw),
                Type::F32 => Value::F32(f32::from_bits(raw as u32)),
                Type::F64 => Value::F64(f64::from_bits(raw)),
                Type::Func(_) => Value::Func(slime_mir::FuncId(raw as u32)),
                Type::Slice { ref elem, .. } => {
                    let stride = array_elem_stride(&host.module, elem).unwrap_or(1) as usize;
                    if let Err(st) = host.shadow_check_read(raw as *const u8, 16) {
                        return st;
                    }
                    let hdr = read_arg_bytes(raw as *const u8, 16, |b| {
                        let ptr = u64::from_ne_bytes(b[0..8].try_into().unwrap_or([0; 8])) as usize;
                        let len = u64::from_ne_bytes(b[8..16].try_into().unwrap_or([0; 8])) as usize;
                        (ptr, len)
                    });
                    let Some((data_ptr, len)) = hdr else {
                        return err_code(TrapCode::Panic);
                    };
                    let byte_len = len.saturating_mul(stride);
                    if byte_len > 0 {
                        if let Err(st) = host.shadow_check_read(data_ptr as *const u8, byte_len) {
                            return st;
                        }
                    }
                    let Some(raw_bytes) = read_arg_bytes(data_ptr as *const u8, byte_len, |b| b.to_vec()) else {
                        return err_code(TrapCode::Panic);
                    };
                    sptr = Some((data_ptr as *mut u8, len, stride));
                    let elems = (0..len)
                        .map(|i| {
                            let off = i * stride;
                            let v = if stride >= 4 {
                                u32::from_ne_bytes(raw_bytes[off..off + 4].try_into().unwrap_or([0; 4]))
                            } else {
                                u32::from(raw_bytes[off])
                            };
                            Value::U32(v)
                        })
                        .collect();
                    Value::Array(elems)
                }
                Type::Columns(_) => {
                    let Some(cols) = host.fetch_columns(raw) else {
                        return err_code(TrapCode::StaleHandle);
                    };
                    Value::Columns(cols)
                }
                _ => {
                    let Ok(sz) = type_size_abi(&host.module, &ty) else {
                        return err_code(TrapCode::Panic);
                    };
                    if let Err(st) = host.shadow_check_read(raw as *const u8, sz as usize) {
                        return st;
                    }
                    let decoded = read_arg_bytes(raw as *const u8, sz as usize, |b| {
                        unmarshal_value_with_cols(
                            &host.module,
                            &ty,
                            b,
                            &|id| host.fetch_table(id),
                            &|id| host.fetch_columns(id),
                        )
                    });
                    match decoded {
                        Some(Ok(v)) => v,
                        Some(Err(code)) => return err_code(code),
                        None => return err_code(TrapCode::Panic),
                    }
                }
            };
            slice_ptrs.push(sptr);
            vals.push(v);
        }

        let read_wb = if (cap == "Fs" && method == "file_read")
            || (cap == "Net" && method == "tcpstream_read")
            || (cap == "Tls" && method == "tlsstream_read")
        {
            slice_ptrs.get(1).copied().flatten()
        } else {
            None
        };
        let (call_method, call_vals): (&str, Vec<Value>) = if let Some((_, cap_len, _)) = read_wb {
            let mut cv = vec![vals[0].clone(), Value::U64(cap_len as u64)];
            if cap == "Net" {
                if let Some(dl) = vals.get(2) {
                    cv.push(dl.clone());
                }
            }
            let mname = match cap.as_str() {
                "Fs" => "file_read_into",
                "Net" => "tcpstream_read_into",
                _ => "tlsstream_read_into",
            };
            (mname, cv)
        } else {
            (method.as_str(), vals)
        };

        let call_res = host.call_capability(&cap, call_method, call_vals);
        let mut val = match call_res {
            Some(Ok(v)) => v,
            Some(Err(code)) => {
                host.record_rt_trap_ops(
                    TrapOperandKind::None,
                    0,
                    0,
                    Some(format!("capability call `{cap}.{method}` failed")),
                );
                return err_code(code);
            }
            None => {
                host.record_rt_trap_ops(
                    TrapOperandKind::None,
                    0,
                    0,
                    Some(format!("capability call `{cap}.{method}` failed")),
                );
                return err_code(TrapCode::MissingCapability);
            }
        };

        if let Some((buf_ptr, cap_len, stride)) = read_wb {
            if let Value::Enum { id, variant: 0, ref payload } = val {
                let bytes: Vec<u8> = match payload.first() {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|v| match v {
                            Value::U32(b) => Some(*b as u8),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                let n = bytes.len().min(cap_len);
                let byte_n = n.saturating_mul(stride);
                if byte_n > 0 {
                    if let Err(st) = host.shadow_check_write(buf_ptr, byte_n) {
                        return st;
                    }
                    if with_bytes_mut(buf_ptr, byte_n, |dst| {
                        if stride >= 4 {
                            for (i, &b) in bytes[..n].iter().enumerate() {
                                dst[i * stride..i * stride + 4].copy_from_slice(&u32::from(b).to_ne_bytes());
                            }
                        } else {
                            dst[..n].copy_from_slice(&bytes[..n]);
                        }
                    }).is_none() {
                        return err_code(TrapCode::Panic);
                    }
                }
                val = Value::Enum { id, variant: 0, payload: vec![Value::U64(n as u64)] };
            }
        }

        if ret_type_idx != u32::MAX {
            if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
                return st;
            }
            let Some(ret_ty) = host.read_type(ret_type_idx as usize).cloned() else {
                return err_code(TrapCode::Panic);
            };
            slime_vm::normalize_cap_value(&host.module, &ret_ty, &mut val);
            let module = Arc::clone(&host.module);
            let mut new_tables = Vec::new();
            let mut new_cols = Vec::new();
            let mut next_id = host.next_table_handle;
            let mut next_col_id = host.next_columns_handle;
            let marshalled = with_bytes_mut(out_ptr, out_len as usize, |dst| {
                marshal_value_with_cols(
                    &module,
                    &ret_ty,
                    &val,
                    dst,
                    &mut |tbl| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, tbl.table_id)?;
                        let id = next_id;
                        next_id += 1;
                        new_tables.push((id, tbl.clone(), nt_ty));
                        Ok(id)
                    },
                    &mut |elem_ty, cols| {
                        let id = next_col_id;
                        next_col_id += 1;
                        new_cols.push((id, cols.clone(), elem_ty.clone()));
                        Ok(id)
                    },
                )
            });
            let res = match marshalled {
                Some(Ok(())) => host.commit_nested_handles(next_id, new_tables, next_col_id, new_cols),
                Some(Err(code)) => Err(code),
                None => Err(TrapCode::Panic),
            };
            if let Err(code) = res {
                return err_code(code);
            }
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}
pub(crate) extern "C" fn rt_mark_tainted(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.boundary_tainted = true;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_shared_new(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    byte_len: u32,
    _align: u32,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let n = byte_len as usize;
        let mut buf = AlignedBuf::new_zeroed(n);
        if n > 0 {
            let copied = with_bytes(src_ptr, n, |src| {
                buf.as_bytes_mut()[..n].copy_from_slice(src);
            });
            if copied.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        let id = host.sync.next_shared_id.fetch_add(1, Ordering::Relaxed);
        host.record_alloc(u64::from(byte_len) + 16);
        host.sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, (Arc::new(AtomicU64::new(1)), Arc::new(AtomicU64::new(1)), Some(buf)));
        if write_raw_u64(out_handle_ptr, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_shared_clone(
    ctx: *mut JitContext,
    handle: u64,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((rc, _, _)) = cells.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        rc.fetch_add(1, Ordering::Relaxed);
        drop(cells);
        if write_raw_u64(out_handle_ptr, handle) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_shared_get(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
    byte_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let (reg_outer, status) = {
            let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
            let Some((_, _, Some(buf))) = cells.get(&handle) else {
                return TrapCode::StaleHandle as u32;
            };
            if byte_len == u32::MAX {
                let ptr_val = buf.as_bytes().as_ptr() as u64;
                let reg_outer = (!buf.as_bytes().is_empty())
                    .then(|| (ptr_val as usize, buf.as_bytes().len()));
                let st = if write_raw_u64(out_ptr, ptr_val) { 0 } else { TrapCode::Panic as u32 };
                (reg_outer, st)
            } else {
                let n = byte_len as usize;
                let st = if n == 0 {
                    0
                } else if n > buf.as_bytes().len() {
                    TrapCode::OutOfBounds as u32
                } else if with_bytes_mut(out_ptr, n, |dst| {
                    dst.copy_from_slice(&buf.as_bytes()[..n]);
                })
                .is_some()
                {
                    0
                } else {
                    TrapCode::Panic as u32
                };
                (None, st)
            }
        };
        let layer = host
            .sync
            .shared_once_layers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .cloned();
        if reg_outer.is_some() || layer.is_some() {
            register_once_view(host, crate::conc::ONCE_HANDLE_BIT | handle, reg_outer, layer);
        }
        status
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_enter_steps(ctx: *mut JitContext, limit: u64) -> u32 {
    with_host_mut(ctx, |host| {
        host.step_scopes.push(Arc::new(AtomicU64::new(limit)));
        0
    }).unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_leave_steps(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.step_scopes.pop();
        0
    }).unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_charge_step(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        for limit in &host.step_scopes {
            if limit.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_err() {
                host.sync.mark_step_failure();
                return TrapCode::Panic as u32;
            }
        }
        if host.sync.charge_step() { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_buffer_copies(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if write_raw_u64(out, host.buffer_copies) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_heap_bytes(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if write_raw_u64(out, host.alloc_bytes) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_heap_allocs(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if write_raw_u64(out, host.alloc_count) { 0 } else { TrapCode::Panic as u32 }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_shared_rc(ctx: *mut JitContext, handle: u64, out_rc_ptr: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let rc = host
            .sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .map_or(0, |(c, _, _)| c.load(Ordering::Acquire));
        if write_raw_u64(out_rc_ptr, rc) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_shared_drop_take(
    ctx: *mut JitContext,
    handle: u64,
    out_payload_ptr: *mut u8,
    byte_len: u32,
    out_is_last_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let (removed, freed_block) = {
            let mut cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
            let Some((rc, wc, slot)) = cells.get_mut(&handle) else {
                return TrapCode::StaleHandle as u32;
            };
            if rc.fetch_sub(1, Ordering::AcqRel) == 1 {
                let payload = slot.take();
                let free = wc.fetch_sub(1, Ordering::AcqRel) == 1;
                if free {
                    cells.remove(&handle);
                }
                (payload, free)
            } else {
                (None, false)
            }
        };
        if let Some(buf) = removed {
            let n = byte_len as usize;
            if n > buf.as_bytes().len() {
                return TrapCode::OutOfBounds as u32;
            }
            if n > 0
                && with_bytes_mut(out_payload_ptr, n, |dst| {
                    dst.copy_from_slice(&buf.as_bytes()[..n]);
                })
                .is_none()
            {
                return TrapCode::Panic as u32;
            }
            if freed_block {
                host.free_count += 1;
                host.drop_count += 1;
            }
            if write_raw_u32(out_is_last_ptr, 1) {
                0
            } else {
                TrapCode::Panic as u32
            }
        } else if write_raw_u32(out_is_last_ptr, 0) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_weak_downgrade(
    ctx: *mut JitContext,
    handle: u64,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, wc, _)) = cells.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        wc.fetch_add(1, Ordering::Relaxed);
        drop(cells);
        if write_raw_u64(out_handle_ptr, handle) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_weak_clone(
    ctx: *mut JitContext,
    handle: u64,
    out_handle_ptr: *mut u8,
) -> u32 {
    rt_weak_downgrade(ctx, handle, out_handle_ptr)
}
pub(crate) extern "C" fn rt_weak_upgrade(
    ctx: *mut JitContext,
    handle: u64,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let upgraded = match cells.get(&handle) {
            Some((rc, _, Some(_))) => {
                let mut cur = rc.load(Ordering::Acquire);
                loop {
                    if cur == 0 {
                        break 0;
                    }
                    match rc.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
                        Ok(_) => break handle,
                        Err(next) => cur = next,
                    }
                }
            }
            _ => 0,
        };
        drop(cells);
        if write_raw_u64(out_handle_ptr, upgraded) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_weak_strong_rc(ctx: *mut JitContext, handle: u64, out_rc_ptr: *mut u8) -> u32 {
    rt_shared_rc(ctx, handle, out_rc_ptr)
}
pub(crate) extern "C" fn rt_weak_weak_rc(ctx: *mut JitContext, handle: u64, out_rc_ptr: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let wc = host
            .sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .map_or(0, |(rc, wc, _)| {
                let s = rc.load(Ordering::Acquire);
                let w = wc.load(Ordering::Acquire);
                if s > 0 { w.saturating_sub(1) } else { w }
            });
        if write_raw_u64(out_rc_ptr, wc) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_weak_drop(ctx: *mut JitContext, handle: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let mut cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, wc, _)) = cells.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        if wc.fetch_sub(1, Ordering::AcqRel) == 1 {
            cells.remove(&handle);
            host.free_count += 1;
            host.drop_count += 1;
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_fat_alloc(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    byte_len: u32,
    _vtable_id: u32,
    out_data_id_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let n = byte_len as usize;
        let mut buf = AlignedBuf::new_zeroed(n);
        if n > 0 {
            let copied = with_bytes(src_ptr, n, |src| {
                buf.as_bytes_mut()[..n].copy_from_slice(src);
            });
            if copied.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        let id = host.next_fat_id;
        host.next_fat_id += 1;
        host.record_alloc(u64::from(byte_len));
        let (sid, _) = host.shadow.register_heap(
            None,
            buf.as_mut_ptr() as usize,
            n,
            RegionKind::HeapCell,
            true,
            true,
        );
        host.fat_cells.insert(id, (buf, sid));
        if write_raw_u64(out_data_id_ptr, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_fat_resolve(
    ctx: *mut JitContext,
    data_id: u64,
    owned: u32,
    out_ptr: *mut u8,
) -> u32 {
    if owned == 0 {
        return if write_raw_u64(out_ptr, data_id) {
            0
        } else {
            TrapCode::Panic as u32
        };
    }
    if data_id == 0 {
        return if write_raw_u64(out_ptr, 0) {
            0
        } else {
            TrapCode::Panic as u32
        };
    }
    with_host_mut(ctx, |host| {
        let Some((buf, _)) = host.fat_cells.get_mut(&data_id) else {
            return TrapCode::StaleHandle as u32;
        };
        let ptr_val = buf.as_mut_ptr() as usize as u64;
        if write_raw_u64(out_ptr, ptr_val) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_fat_free(ctx: *mut JitContext, data_id: u64, owned: u32) -> u32 {
    if owned == 0 || data_id == 0 {
        return 0;
    }
    with_host_mut(ctx, |host| {
        let Some((_, sid)) = host.fat_cells.remove(&data_id) else {
            return TrapCode::StaleHandle as u32;
        };
        if sid != 0 {
            host.shadow.retire_heap(sid, RetireReason::Freed);
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_extern_pack_slice(
    ctx: *mut JitContext,
    slice_hdr: *const u8,
    narrow_bits: u32,
    out_id_ptr: *mut u8,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some((base_addr, count)) = read_slice_header(slice_hdr) else {
            return TrapCode::Panic as u32;
        };
        let bytes_per_elem = match narrow_bits {
            8 => 1usize,
            16 => 2usize,
            _ => return TrapCode::Panic as u32,
        };
        let packed_len = match count.checked_mul(bytes_per_elem) {
            Some(n) => n,
            None => return TrapCode::IntegerOverflow as u32,
        };
        let mut buf = AlignedBuf::new_zeroed(packed_len);
        if count > 0 {
            let wide_len = match count.checked_mul(4) {
                Some(n) => n,
                None => return TrapCode::IntegerOverflow as u32,
            };
            let ok = with_bytes(base_addr as *const u8, wide_len, |raw| {
                let dst = buf.as_bytes_mut();
                for (i, &chunk) in raw.as_chunks::<4>().0.iter().enumerate() {
                    let word = u32::from_ne_bytes(chunk);
                    if narrow_bits == 8 {
                        dst[i] = word as u8;
                    } else {
                        let le = (word as u16).to_le_bytes();
                        dst[i * 2] = le[0];
                        dst[i * 2 + 1] = le[1];
                    }
                }
            });
            if ok.is_none() {
                return TrapCode::OutOfBounds as u32;
            }
        }
        let ptr_val = buf.as_mut_ptr() as usize as u64;
        let id = host.next_extern_scratch_id;
        host.next_extern_scratch_id = id.wrapping_add(1).max(1);
        host.extern_scratch.insert(id, buf);
        if write_raw_u64(out_id_ptr, id) && write_raw_u64(out_ptr, ptr_val) {
            0
        } else {
            host.extern_scratch.remove(&id);
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}
pub(crate) extern "C" fn rt_extern_unpack_slice(
    ctx: *mut JitContext,
    scratch_id: u64,
    slice_hdr: *const u8,
    narrow_bits: u32,
    writeback: u32,
    signed: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(buf) = host.extern_scratch.remove(&scratch_id) else {
            return TrapCode::StaleHandle as u32;
        };
        if writeback == 0 {
            return 0;
        }
        let bytes_per_elem = match narrow_bits {
            8 => 1usize,
            16 => 2usize,
            _ => return TrapCode::Panic as u32,
        };
        let Some((base_addr, count)) = read_slice_header(slice_hdr) else {
            return TrapCode::Panic as u32;
        };
        if count > 0 {
            let Some(packed_len) = count.checked_mul(bytes_per_elem) else {
                return TrapCode::IntegerOverflow as u32;
            };
            let Some(wide_len) = count.checked_mul(4) else {
                return TrapCode::IntegerOverflow as u32;
            };
            let src = buf.as_bytes();
            if src.len() < packed_len {
                return TrapCode::OutOfBounds as u32;
            }
            let ok = with_bytes_mut(base_addr as *mut u8, wide_len, |dst| {
                for (i, chunk) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let word = match (narrow_bits, signed != 0) {
                        (8, false) => u32::from(src[i]),
                        (8, true) => src[i] as i8 as i32 as u32,
                        (16, false) => u32::from(u16::from_le_bytes([src[i * 2], src[i * 2 + 1]])),
                        (16, true) => i16::from_le_bytes([src[i * 2], src[i * 2 + 1]]) as i32 as u32,
                        _ => unreachable!("narrow_bits validated as 8 or 16"),
                    };
                    *chunk = word.to_ne_bytes();
                }
            });
            if ok.is_none() {
                return TrapCode::OutOfBounds as u32;
            }
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}
fn register_once_layer_buffers(
    host: &mut crate::runtime::JitHostState,
    layer: &crate::conc::OnceReadLayer,
) {
    for buf in layer.buffers.values() {
        let used = buf.len as usize * buf.stride;
        if used > 0 {
            host.shadow.register_heap(
                None,
                buf.data.as_bytes().as_ptr() as usize,
                used,
                RegionKind::StaticLiteral,
                false,
                true,
            );
        }
    }
    for sub in &layer.shared_layers {
        register_once_layer_buffers(host, sub);
    }
}

pub(crate) fn register_once_view(
    host: &mut crate::runtime::JitHostState,
    view_key: u64,
    reg_outer: Option<(usize, usize)>,
    layer: Option<std::sync::Arc<crate::conc::OnceReadLayer>>,
) {
    if let Some((base, len)) = reg_outer {
        host.shadow.register_heap(None, base, len, RegionKind::StaticLiteral, false, true);
    }
    if let Some(layer) = layer {
        if host.once_views.insert(view_key, std::sync::Arc::clone(&layer)).is_none() {
            register_once_layer_buffers(host, &layer);
        }
    }
}

pub(crate) extern "C" fn rt_once_begin(
    ctx: *mut JitContext,
    cell_id: u32,
    out_ptr: *mut u8,
    byte_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let me = std::thread::current().id();
        let mut cells = host.sync.once_cells.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match cells.get(&cell_id) {
                Some(crate::conc::OnceEntry::Ready(buf, layer)) => {
                    let reg_outer = (byte_len == u32::MAX && !buf.as_bytes().is_empty())
                        .then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len()));
                    let layer = layer.clone();
                    let status = write_once_out(buf, out_ptr, byte_len);
                    drop(cells);
                    register_once_view(host, u64::from(cell_id), reg_outer, layer);
                    return status;
                }
                Some(crate::conc::OnceEntry::Initializing(tid)) => {
                    if *tid == me {
                        return TrapCode::Panic as u32;
                    }
                    cells = host.sync.once_cv.wait(cells).unwrap_or_else(|e| e.into_inner());
                }
                None => {
                    cells.insert(cell_id, crate::conc::OnceEntry::Initializing(me));
                    return u32::MAX;
                }
            }
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_commit(
    ctx: *mut JitContext,
    cell_id: u32,
    src_ptr: *const u8,
    src_len: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let n = src_len as usize;
        let mut raw = vec![0u8; n];
        if n > 0 {
            let copied = with_bytes(src_ptr, n, |src| {
                raw[..n].copy_from_slice(src);
            });
            if copied.is_none() {
                let mut cells = host.sync.once_cells.lock().unwrap_or_else(|e| e.into_inner());
                cells.remove(&cell_id);
                host.sync.once_cv.notify_all();
                return TrapCode::Panic as u32;
            }
        }
        let elem_ty = host.module.functions.iter().find_map(|f| match f.intrinsic.as_ref()? {
            slime_mir::MirIntrinsic::OnceGet { id, elem_ty, .. } if *id == cell_id => Some(elem_ty.clone()),
            _ => None,
        });
        let (final_bytes, layer) = if let Some(elem_ty) = elem_ty {
            match crate::conc::snapshot_once_value(host, elem_ty, raw) {
                Ok(v) => v,
                Err(code) => {
                    let mut cells = host.sync.once_cells.lock().unwrap_or_else(|e| e.into_inner());
                    cells.remove(&cell_id);
                    host.sync.once_cv.notify_all();
                    return code;
                }
            }
        } else {
            (raw, None)
        };
        let mut buf = AlignedBuf::new_zeroed(final_bytes.len());
        if !final_bytes.is_empty() {
            buf.as_bytes_mut()[..final_bytes.len()].copy_from_slice(&final_bytes);
        }
        let reg_outer = (out_len == u32::MAX && !buf.as_bytes().is_empty())
            .then(|| (buf.as_bytes().as_ptr() as usize, buf.as_bytes().len()));
        let status = write_once_out(&buf, out_ptr, out_len);
        let mut cells = host.sync.once_cells.lock().unwrap_or_else(|e| e.into_inner());
        cells.insert(cell_id, crate::conc::OnceEntry::Ready(buf, layer.clone()));
        host.sync.once_cv.notify_all();
        drop(cells);
        register_once_view(host, u64::from(cell_id), reg_outer, layer);
        status
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_once_abort(ctx: *mut JitContext, cell_id: u32) -> u32 {
    with_host_mut(ctx, |host| {
        let mut cells = host.sync.once_cells.lock().unwrap_or_else(|e| e.into_inner());
        cells.remove(&cell_id);
        host.sync.once_cv.notify_all();
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn write_once_out(buf: &AlignedBuf, out_ptr: *mut u8, byte_len: u32) -> u32 {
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
        return TrapCode::OutOfBounds as u32;
    }
    if with_bytes_mut(out_ptr, n, |dst| dst.copy_from_slice(&buf.as_bytes()[..n])).is_some() {
        0
    } else {
        TrapCode::Panic as u32
    }
}

pub(crate) fn read_slice_header(slice_hdr: *const u8) -> Option<(usize, usize)> {
    with_bytes(slice_hdr, crate::NATIVE_SLICE_SIZE as usize, |raw| {
        let p_off = crate::NATIVE_SLICE_PTR_OFF as usize;
        let l_off = crate::NATIVE_SLICE_LEN_OFF as usize;
        let base = u64::from_ne_bytes(raw[p_off..p_off + 8].try_into().ok()?) as usize;
        let len = u64::from_ne_bytes(raw[l_off..l_off + 8].try_into().ok()?) as usize;
        Some((base, len))
    })
    .flatten()
}
