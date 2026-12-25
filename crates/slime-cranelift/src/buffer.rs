//! Contiguous ABI storage shared by JIT array indexing and borrowed slices.
//! The backing allocation stays at a stable address until a verified exclusive
//! operation grows the owner. VM values are marshalled only at host boundaries.
use super::*;
use slime_vm::HandleValue;

pub(super) struct Buffer {
    table_id: u32,
    pub(super) elem: Type,
    pub(super) data: AlignedBuf,
    stride: usize,
    capacity: u32,
    pub(super) len: u32,
    pub(super) shadow_id: u64,
    pub(super) shadow_epoch: u64,
}

impl Buffer {
    pub(super) fn new(
        module: &Module,
        table_id: u32,
        elem: Type,
        capacity: u32,
        shadow: &mut ShadowVerifier,
    ) -> Result<Self, TrapCode> {
        let stride = array_elem_stride(module, &elem)
            .ok_or(TrapCode::Panic)?
            .max(1) as usize;
        let mut buffer = Self {
            table_id,
            elem,
            data: AlignedBuf::new_zeroed(0),
            stride,
            capacity: 0,
            len: 0,
            shadow_id: 0,
            shadow_epoch: 0,
        };
        if let Err(code) = buffer.reserve(capacity, shadow, module) {
            return Err(TrapCode::from_u32(code).unwrap_or(TrapCode::Panic));
        }
        Ok(buffer)
    }

    pub(super) fn verify_canary(&self, shadow: &mut ShadowVerifier, module: &Module) -> u32 {
        if let Err(off) = self.data.verify_canary() {
            return shadow.record_canary_error(
                module,
                self.data.as_bytes().as_ptr() as usize,
                self.data.byte_len(),
                self.shadow_epoch,
                off,
            );
        }
        0
    }

    pub(super) fn reserve(
        &mut self,
        additional: u32,
        shadow: &mut ShadowVerifier,
        module: &Module,
    ) -> Result<bool, u32> {
        let needed = self
            .len
            .checked_add(additional)
            .ok_or_else(|| err_code(TrapCode::IntegerOverflow))?;
        if needed <= self.capacity {
            return Ok(false);
        }
        let can = self.verify_canary(shadow, module);
        if can != 0 {
            return Err(can);
        }
        let capacity = self.capacity.saturating_mul(2).max(needed);
        let size = self
            .stride
            .checked_mul(capacity as usize)
            .ok_or_else(|| err_code(TrapCode::OutOfMemory))?;
        let guard_id = shadow.next_guard_id();
        let mut grown = AlignedBuf::try_new_zeroed_for(size, guard_id)
            .ok_or_else(|| err_code(TrapCode::OutOfMemory))?;
        let used = self.len as usize * self.stride;
        grown.as_bytes_mut()[..used].copy_from_slice(&self.data.as_bytes()[..used]);
        if self.shadow_id != 0 {
            shadow.retire_heap(self.shadow_id, RetireReason::Realloc);
        }
        let (sid, epoch) = shadow.register_heap(
            guard_id,
            grown.as_bytes().as_ptr() as usize,
            used,
            RegionKind::BufferData,
            true,
            true,
        );
        self.capacity = capacity;
        self.data = grown;
        self.shadow_id = sid;
        self.shadow_epoch = epoch;
        Ok(true)
    }

    pub(super) fn sync_shadow_len(&self, shadow: &mut ShadowVerifier) {
        shadow.resize_heap(self.shadow_id, self.len as usize * self.stride, true);
    }

    fn range(&self, i: u32, len: u32) -> Result<std::ops::Range<usize>, TrapCode> {
        if i >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        if len as usize > self.stride {
            return Err(TrapCode::Panic);
        }
        let start = i as usize * self.stride;
        Ok(start..start + len as usize)
    }

    pub(super) fn read(&self, i: u32, out: *mut u8, len: u32) -> Result<(), TrapCode> {
        let row = &self.data.as_bytes()[self.range(i, len)?];
        with_bytes_mut(out, len as usize, |dst| dst.copy_from_slice(row)).ok_or(TrapCode::Panic)
    }

    pub(super) fn write(&mut self, i: u32, src: *const u8, len: u32) -> Result<(), TrapCode> {
        let range = self.range(i, len)?;
        with_bytes(src, len as usize, |row| {
            self.data.as_bytes_mut()[range].copy_from_slice(row)
        })
        .ok_or(TrapCode::Panic)
    }

    pub(super) fn handle(&self, i: u32, out: *mut u8) -> Result<(), TrapCode> {
        if i >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        let h = HandleValue {
            table_id: self.table_id,
            slot: i,
            gen: 1,
        };
        write_raw_handle(out, h)
            .then_some(())
            .ok_or(TrapCode::Panic)
    }

    pub(super) fn push(
        &mut self,
        src: *const u8,
        len: u32,
        out: *mut u8,
        shadow: &mut ShadowVerifier,
        module: &Module,
    ) -> Result<bool, u32> {
        let grew = self.reserve(1, shadow, module)?;
        let i = self.len;
        self.len += 1;
        if let Err(code) = self.write(i, src, len).and_then(|()| self.handle(i, out)) {
            self.len = i;
            return Err(err_code(code));
        }
        self.sync_shadow_len(shadow);
        Ok(grew)
    }

    #[cfg(test)]
    pub(super) fn pop(
        &mut self,
        h: HandleValue,
        out: *mut u8,
        shadow: &mut ShadowVerifier,
    ) -> Result<(), TrapCode> {
        if h.table_id != self.table_id {
            return Err(TrapCode::WrongTable);
        }
        if h.gen != 1 || self.len.checked_sub(1) != Some(h.slot) {
            return Err(TrapCode::StaleHandle);
        }
        self.len -= 1;
        self.sync_shadow_len(shadow);
        if !out.is_null() && !write_raw_u8(out, 1) {
            return Err(TrapCode::Panic);
        }
        Ok(())
    }

    pub(super) fn remove(
        &mut self,
        h: HandleValue,
        out: *mut u8,
        shadow: &mut ShadowVerifier,
        swap: bool,
    ) -> Result<(), TrapCode> {
        if h.table_id != self.table_id {
            return Err(TrapCode::WrongTable);
        }
        if h.gen != 1 || h.slot >= self.len {
            return Err(TrapCode::StaleHandle);
        }
        let idx = h.slot as usize;
        let last = (self.len - 1) as usize;
        if idx != last {
            let stride = self.stride;
            let bytes = self.data.as_bytes_mut();
            if swap {
                bytes.copy_within(last * stride..(last + 1) * stride, idx * stride);
            } else {
                bytes.copy_within((idx + 1) * stride..self.len as usize * stride, idx * stride);
            }
        }
        self.len -= 1;
        self.sync_shadow_len(shadow);
        if !out.is_null() && !write_raw_u8(out, 1) {
            return Err(TrapCode::Panic);
        }
        Ok(())
    }

    pub(super) fn from_host_with_cols(
        module: &Module,
        t: &TableInstance,
        elem: Type,
        shadow: &mut ShadowVerifier,
        reg_table: &mut dyn FnMut(&TableInstance) -> Result<u64, TrapCode>,
        reg_cols: &mut dyn FnMut(&Type, &slime_vm::ColumnsInstance) -> Result<u64, TrapCode>,
    ) -> Result<Self, TrapCode> {
        let mut buffer = Self::new(module, t.table_id, elem, t.len(), shadow)?;
        buffer.len = t.len();
        for i in 0..t.len() {
            let range = buffer.range(i, buffer.stride as u32)?;
            marshal_value_with_cols(
                module,
                &buffer.elem,
                &t.get_at(i)?,
                &mut buffer.data.as_bytes_mut()[range],
                &mut |nt| reg_table(nt),
                &mut |et, nc| reg_cols(et, nc),
            )?;
        }
        buffer.sync_shadow_len(shadow);
        Ok(buffer)
    }

    pub(super) fn to_host_with_cols(
        &self,
        module: &Module,
        get_table: &dyn Fn(u64) -> Option<TableInstance>,
        get_cols: &dyn Fn(u64) -> Option<slime_vm::ColumnsInstance>,
    ) -> Result<TableInstance, TrapCode> {
        let mut t = TableInstance::new(
            self.table_id,
            None,
            vec![("value".into(), self.elem.clone())],
            self.len,
        );
        for i in 0..self.len {
            let range = self.range(i, self.stride as u32)?;
            let v = unmarshal_value_with_cols(
                module,
                &self.elem,
                &self.data.as_bytes()[range],
                &|id| get_table(id),
                &|id| get_cols(id),
            )?;
            t.insert(v)?;
        }
        Ok(t)
    }
}

pub(super) fn fetch_table_with_cols(
    module: &Module,
    id: u64,
    buffers: &HashMap<u64, Buffer>,
    tables: &HashMap<u64, HostTable>,
    columns: &HashMap<u64, HostColumns>,
) -> Option<TableInstance> {
    if let Some(buf) = buffers.get(&id) {
        return buf
            .to_host_with_cols(
                module,
                &|nid| fetch_table_with_cols(module, nid, buffers, tables, columns),
                &|cid| columns.get(&cid).map(|c| c.instance.clone()),
            )
            .ok();
    }
    tables.get(&id).map(|t| t.instance.clone())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_buffer_tree(
    module: &Module,
    id: u64,
    tbl: TableInstance,
    elem_ty: Type,
    next_table_handle: &mut u64,
    next_columns_handle: &mut u64,
    buffers: &mut HashMap<u64, Buffer>,
    tables: &mut HashMap<u64, HostTable>,
    columns: &mut HashMap<u64, HostColumns>,
    shadow: &mut ShadowVerifier,
) -> Result<(), TrapCode> {
    let mut pending = vec![(id, tbl, elem_ty)];
    while let Some((cur_id, cur_tbl, cur_ty)) = pending.pop() {
        if is_buffer(module, cur_tbl.table_id) {
            let mut new_nested = Vec::new();
            let mut new_cols = Vec::new();
            let buf = Buffer::from_host_with_cols(
                module,
                &cur_tbl,
                cur_ty,
                shadow,
                &mut |nt| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(module, nt.table_id)?;
                    let nid = *next_table_handle;
                    *next_table_handle += 1;
                    new_nested.push((nid, nt.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = *next_columns_handle;
                    *next_columns_handle += 1;
                    new_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )?;
            buffers.insert(cur_id, buf);
            for (cid, nc, n_et) in new_cols {
                columns.insert(cid, HostColumns::new(module, nc, n_et));
            }
            pending.extend(new_nested);
        } else {
            tables.insert(
                cur_id,
                HostTable {
                    instance: cur_tbl,
                    elem_ty: cur_ty,
                },
            );
        }
    }
    Ok(())
}

pub(super) fn is_buffer(module: &Module, table_id: u32) -> bool {
    module
        .tables
        .get(table_id as usize)
        .and_then(|t| module.table_types.get(t.elem_type.index()))
        .is_some_and(|tt| tt.buffer.is_some())
}

pub(super) extern "C" fn rt_buffer_view(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out, 16) {
            return st;
        }
        let Some(buffer) = host.buffers.get_mut(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        with_bytes_mut(out, 16, |header| {
            header[..8].copy_from_slice(&(buffer.data.as_mut_ptr() as u64).to_ne_bytes());
            header[8..].copy_from_slice(&u64::from(buffer.len).to_ne_bytes());
            ok()
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic))
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{BufferLayout, ElemTypeId, TableDef, TableId, TableTypeDef};

    fn buffer_module() -> Module {
        let mut m = Module::new("buf_test");
        let tt = ElemTypeId(m.table_types.len() as u32);
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: tt,
            name: "u32_buf".into(),
            elem_ty: Type::U32,
        });
        m.tables.push(TableDef {
            id: TableId(0),
            name: "buf".into(),
            elem_type: tt,
        });
        m
    }

    #[test]
    fn buffer_pop_distinguishes_wrong_table_from_stale_handle() {
        let m = buffer_module();
        let mut shadow = ShadowVerifier::new(false);
        let mut buf = Buffer::new(&m, 0, Type::U32, 2, &mut shadow).expect("buffer");
        let val = 7u32.to_ne_bytes();
        let mut raw_h = [0u8; 12];
        assert_eq!(buf.push(val.as_ptr(), 4, raw_h.as_mut_ptr(), &mut shadow, &m), Ok(false));
        assert_eq!(buf.push(val.as_ptr(), 4, raw_h.as_mut_ptr(), &mut shadow, &m), Ok(false));

        let wrong_table = HandleValue { table_id: 99, slot: 1, gen: 1 };
        assert_eq!(buf.pop(wrong_table, std::ptr::null_mut(), &mut shadow), Err(TrapCode::WrongTable));
        let non_tail = HandleValue { table_id: 0, slot: 0, gen: 1 };
        assert_eq!(buf.pop(non_tail, std::ptr::null_mut(), &mut shadow), Err(TrapCode::StaleHandle));
        let bad_gen = HandleValue { table_id: 0, slot: 1, gen: 2 };
        assert_eq!(buf.pop(bad_gen, std::ptr::null_mut(), &mut shadow), Err(TrapCode::StaleHandle));
        assert_eq!(buf.len, 2);

        let mut popped = 0u8;
        let tail = HandleValue { table_id: 0, slot: 1, gen: 1 };
        assert_eq!(buf.pop(tail, &mut popped, &mut shadow), Ok(()));
        assert_eq!(popped, 1);
        assert_eq!(buf.len, 1);
    }

    #[test]
    fn failed_buffer_table_new_does_not_drift_alloc_count_or_handles() {
        let mut m = Module::new("buf_oom_test");
        let big_tt = ElemTypeId(0);
        // 2 GiB stride * u32::MAX capacity exceeds isize::MAX so reservation
        // fails immediately without touching gigabytes of host RAM.
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: big_tt,
            name: "huge_buf".into(),
            elem_ty: Type::Array(Box::new(Type::U64), 1 << 28),
        });
        m.tables.push(TableDef {
            id: TableId(0),
            name: "huge".into(),
            elem_type: big_tt,
        });
        let small_tt = ElemTypeId(1);
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: small_tt,
            name: "u32_buf".into(),
            elem_ty: Type::U32,
        });
        m.tables.push(TableDef {
            id: TableId(1),
            name: "small".into(),
            elem_type: small_tt,
        });
        let mut host = JitHostState::new(Arc::new(m)).expect("host");
        let dispatch = crate::trampoline::DispatchTable::new(0);
        let mut out = 0u64.to_ne_bytes();
        let status = crate::trampoline::with_scoped_host(&dispatch, &mut host, 8, |ctx| {
            let null_st = rt_table_new(ctx, 1, 4, std::ptr::null_mut());
            assert_eq!(null_st, err_code(TrapCode::Panic));
            rt_table_new(ctx, 0, u32::MAX, out.as_mut_ptr())
        });
        assert_eq!(status, err_code(TrapCode::OutOfMemory));
        assert_eq!(host.alloc_count, 0);
        assert_eq!(host.next_table_handle, 1);
        assert!(host.buffers.is_empty());
        assert!(host.tables.is_empty());

        let status = crate::trampoline::with_scoped_host(&dispatch, &mut host, 8, |ctx| {
            rt_table_new(ctx, 1, 4, out.as_mut_ptr())
        });
        assert_eq!(status, ok());
        assert_eq!(host.alloc_count, 1);
        assert_eq!(host.next_table_handle, 2);
        assert_eq!(u64::from_ne_bytes(out), 1);
    }
}
