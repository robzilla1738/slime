//! Contiguous ABI storage shared by JIT array indexing and borrowed slices.
//! The backing allocation stays at a stable address until a verified exclusive
//! operation grows the owner. VM values are marshalled only at host boundaries.
use std::collections::HashMap;

use slime_mir::{Module, TrapCode, Type};
use slime_vm::TableInstance;

use crate::layout::{
    array_elem_stride, decode_row, encode_row, marshal_value_with_cols, type_contains_table, type_size_abi,
    unmarshal_value_with_cols, CollectionHandle,
};
use crate::shadow::{
    RegionKind, RetireReason, ShadowVerifier,
};
use crate::trampoline::{
    with_bytes, with_bytes_mut, with_host_mut, write_raw_handle,
    write_raw_u8, AlignedBuf, JitContext,
};
use crate::runtime::*;
use crate::iter::columns::HostColumns;
use slime_vm::HandleValue;

pub(crate) struct Buffer {
    pub(crate) table_id: u32,
    pub(crate) elem: Type,
    pub(crate) data: AlignedBuf,
    pub(crate) stride: usize,
    pub(crate) capacity: u32,
    pub(crate) len: u32,
    pub(crate) shadow_id: u64,
    pub(crate) shadow_epoch: u64,
    pub(crate) charged_bytes: u64,
    pub(crate) is_secret: bool,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.is_secret {
            self.data.volatile_zero_if_unique();
        }
    }
}

impl Buffer {
    pub(crate) fn new(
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
            charged_bytes: 0,
            is_secret: false,
        };
        if let Err(code) = buffer.reserve(capacity, shadow, module) {
            return Err(TrapCode::from_u32(code).unwrap_or(TrapCode::Panic));
        }
        Ok(buffer)
    }

    /// Share this buffer's backing storage copy-on-write with a scoped child task.
    /// Reads see the same bytes; the parent keeps its own handle map and can keep
    /// working on unrelated buffers while children run.
    pub(crate) fn share_for_scope(&self) -> Self {
        Self {
            table_id: self.table_id,
            elem: self.elem.clone(),
            data: self.data.shared_clone(),
            stride: self.stride,
            capacity: self.capacity,
            len: self.len,
            shadow_id: self.shadow_id,
            shadow_epoch: self.shadow_epoch,
            charged_bytes: 0,
            is_secret: self.is_secret,
        }
    }

    pub(crate) fn verify_canary(&self, shadow: &mut ShadowVerifier, module: &Module) -> u32 {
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

    pub(crate) fn reserve(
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
        if self.is_secret {
            self.data.volatile_zero_if_unique();
        }
        self.capacity = capacity;
        self.data = grown;
        self.shadow_id = sid;
        self.shadow_epoch = epoch;
        Ok(true)
    }

    pub(crate) fn sync_shadow_len(&self, shadow: &mut ShadowVerifier) {
        shadow.resize_heap(self.shadow_id, self.len as usize * self.stride, true);
    }

    /// Ignore spare capacity. A moved or compacted row can leave stale bytes
    /// beyond the live prefix, including handles now owned by another value.
    pub(crate) fn owned_handles(
        &self,
        module: &Module,
        rows: impl Iterator<Item = u32>,
        out: &mut Vec<CollectionHandle>,
    ) -> Result<(), TrapCode> {
        if self.len == 0 || !crate::layout::type_contains_table(module, &self.elem) {
            return Ok(());
        }
        let mut slots = Vec::new();
        crate::layout::collection_slots(module, &self.elem, 0, &mut slots);
        for i in rows {
            let row = &self.data.as_bytes()[self.range(i, self.stride as u32)?];
            for slot in &slots {
                slot.collect(row, out)?;
            }
        }
        Ok(())
    }

    /// Extract discarded owners before compaction overwrites them. Survivors
    /// move into the live prefix, so their original bytes must never be dropped.
    pub(crate) fn retain(
        &mut self,
        module: &Module,
        keep: &[bool],
        shadow: &mut ShadowVerifier,
    ) -> Result<Vec<CollectionHandle>, TrapCode> {
        if keep.len() != self.len as usize {
            return Err(TrapCode::Panic);
        }
        let mut discarded = Vec::new();
        let dead = (0..self.len).filter(|&i| !keep[i as usize]);
        self.owned_handles(module, dead, &mut discarded)?;
        let mut write = 0;
        for (read, &alive) in keep.iter().enumerate() {
            if alive {
                if write != read {
                    let range = read * self.stride..(read + 1) * self.stride;
                    self.data.as_bytes_mut().copy_within(range, write * self.stride);
                }
                write += 1;
            }
        }
        let old_len = self.len as usize;
        self.len = write as u32;
        if self.is_secret && write < old_len {
            let stride = self.stride;
            self.data.volatile_zero_range(write * stride, old_len * stride);
        }
        self.sync_shadow_len(shadow);
        Ok(discarded)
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

    pub(crate) fn read(&self, i: u32, out: *mut u8, len: u32) -> Result<(), TrapCode> {
        let row = &self.data.as_bytes()[self.range(i, len)?];
        with_bytes_mut(out, len as usize, |dst| dst.copy_from_slice(row)).ok_or(TrapCode::Panic)
    }

    pub(crate) fn write(&mut self, i: u32, src: *const u8, len: u32) -> Result<(), TrapCode> {
        let range = self.range(i, len)?;
        with_bytes(src, len as usize, |row| {
            self.data.as_bytes_mut()[range].copy_from_slice(row)
        })
        .ok_or(TrapCode::Panic)
    }

    pub(crate) fn handle(&self, i: u32, out: *mut u8) -> Result<(), TrapCode> {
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

    pub(crate) fn push(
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
    pub(crate) fn pop(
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
        if self.is_secret {
            let start = self.len as usize * self.stride;
            let end = start + self.stride;
            self.data.volatile_zero_range(start, end);
        }
        self.sync_shadow_len(shadow);
        if !out.is_null() && !write_raw_u8(out, 1) {
            return Err(TrapCode::Panic);
        }
        Ok(())
    }

    pub(crate) fn remove(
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
        if self.is_secret {
            let start = self.len as usize * self.stride;
            let end = start + self.stride;
            self.data.volatile_zero_range(start, end);
        }
        self.sync_shadow_len(shadow);
        if !out.is_null() && !write_raw_u8(out, 1) {
            return Err(TrapCode::Panic);
        }
        Ok(())
    }

    pub(crate) fn from_host_with_cols(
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

    pub(crate) fn to_host_with_cols(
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

/// Cross the host boundary one row at a time. Children stay registered while
/// projecting rows, and only become full VM values when exported.
fn export_rows(
    module: &Module,
    source: &impl RowHandles,
    buffers: &HashMap<u64, Buffer>,
    tables: &HashMap<u64, HostTable>,
    columns: &HashMap<u64, HostColumns>,
    mut write: impl FnMut(u32, slime_vm::Value) -> Result<(), TrapCode>,
) -> Option<()> {
    let ty = source.row_type();
    if type_contains_table(module, ty) {
        let mut row = vec![0; type_size_abi(module, ty).ok()? as usize];
        for i in 0..source.row_count() {
            encode_row(module, ty, &source.row(i).ok()?, &mut row).ok()?;
            let value = unmarshal_value_with_cols(
                module, ty, &row,
                &|nested| fetch_table_with_cols(module, nested, buffers, tables, columns),
                &|nested| fetch_columns_with_tables(module, nested, buffers, tables, columns),
            ).ok()?;
            write(i, value).ok()?;
        }
    }
    Some(())
}

pub(crate) fn fetch_table_with_cols(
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
                &|cid| fetch_columns_with_tables(module, cid, buffers, tables, columns),
            )
            .ok();
    }
    let table = tables.get(&id)?;
    let mut result = table.instance.clone();
    export_rows(module, table, buffers, tables, columns, |i, value| result.set_at(i, value))?;
    Some(result)
}

pub(crate) fn fetch_columns_with_tables(
    module: &Module,
    id: u64,
    buffers: &HashMap<u64, Buffer>,
    tables: &HashMap<u64, HostTable>,
    columns: &HashMap<u64, HostColumns>,
) -> Option<slime_vm::ColumnsInstance> {
    let table = columns.get(&id)?;
    let mut result = table.instance.clone();
    export_rows(module, table, buffers, tables, columns, |i, value| result.set_at(i, value))?;
    Some(result)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_buffer_tree(
    module: &Module,
    mut pending: Vec<(u64, TableInstance, Type)>,
    mut pending_columns: Vec<(u64, slime_vm::ColumnsInstance, Type)>,
    next_table_handle: &mut u64,
    next_columns_handle: &mut u64,
    buffers: &mut HashMap<u64, Buffer>,
    tables: &mut HashMap<u64, HostTable>,
    columns: &mut HashMap<u64, HostColumns>,
    shadow: &mut ShadowVerifier,
) -> Result<(), TrapCode> {
    // Drain both queues before publishing handles. A column can contain
    // tables which in turn contain columns, just as a buffer can.
    while !pending.is_empty() || !pending_columns.is_empty() {
        let table = pending.pop();
        let column = if table.is_none() { pending_columns.pop() } else { None };
        let mut reg_table = |nested: &TableInstance| {
            let (_, _, ty) = table_elem_ty_for_id(module, nested.table_id)?;
            let id = *next_table_handle;
            *next_table_handle += 1;
            pending.push((id, nested.clone(), ty));
            Ok(id)
        };
        let mut reg_columns = |elem: &Type, nested: &slime_vm::ColumnsInstance| {
            let id = *next_columns_handle;
            *next_columns_handle += 1;
            pending_columns.push((id, nested.clone(), elem.clone()));
            Ok(id)
        };
        if let Some((id, instance, elem_ty)) = table {
            if is_buffer(module, instance.table_id) {
                let buf = Buffer::from_host_with_cols(
                    module, &instance, elem_ty, shadow, &mut reg_table, &mut reg_columns,
                )?;
                buffers.insert(id, buf);
            } else {
                let mut entry = HostTable { separate_slots: false, instance, elem_ty, charged_bytes: 0 };
                import_rows(module, &mut entry, &mut reg_table, &mut reg_columns)?;
                tables.insert(id, entry);
            }
        } else if let Some((id, instance, elem_ty)) = column {
            let mut entry = HostColumns::new(module, instance, elem_ty);
            import_rows(module, &mut entry, &mut reg_table, &mut reg_columns)?;
            columns.insert(id, entry);
        }
    }
    Ok(())
}

fn import_rows(
    module: &Module,
    dest: &mut impl RowHandles,
    reg_table: &mut impl FnMut(&TableInstance) -> Result<u64, TrapCode>,
    reg_columns: &mut impl FnMut(&Type, &slime_vm::ColumnsInstance) -> Result<u64, TrapCode>,
) -> Result<(), TrapCode> {
    if type_contains_table(module, dest.row_type()) {
        let mut row = vec![0; type_size_abi(module, dest.row_type()).map_err(|_| TrapCode::Panic)? as usize];
        for i in 0..dest.row_count() {
            marshal_value_with_cols(module, dest.row_type(), &dest.row(i)?, &mut row,
                reg_table, reg_columns)?;
            dest.store_row(i, decode_row(module, dest.row_type(), &row)?)?;
        }
    }
    Ok(())
}

pub(crate) fn is_buffer(module: &Module, table_id: u32) -> bool {
    module
        .tables
        .get(table_id as usize)
        .and_then(|t| module.table_types.get(t.elem_type.index()))
        .is_some_and(|tt| tt.buffer.is_some())
}

pub(crate) extern "C" fn rt_secret_mark_buf(ctx: *mut JitContext, handle: u64) -> u32 {
    if handle == 0 {
        return ok();
    }
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.buffers.get_mut(&handle) {
            buf.is_secret = true;
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

pub(crate) extern "C" fn rt_buffer_view(ctx: *mut JitContext, handle: u64, mutable: u32, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out, 16) {
            return st;
        }
        let view = if mutable != 0 {
            host.buffers.get_mut(&handle).map(|b| (b.data.as_mut_ptr() as u64, b.len))
        } else {
            host.read_buffer(handle).map(|b| (b.data.as_bytes().as_ptr() as u64, b.len))
        };
        let Some((ptr, len)) = view else {
            return err_code(TrapCode::StaleHandle);
        };
        with_bytes_mut(out, 16, |header| {
            header[..8].copy_from_slice(&ptr.to_ne_bytes());
            header[8..].copy_from_slice(&u64::from(len).to_ne_bytes());
            ok()
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic))
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use slime_mir::{BufferLayout, ElemTypeId, Span, TableDef, TableId, TableTypeDef};
    use slime_vm::Value;
    use crate::iter::table::rt_table_new;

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
    fn release_visits_rows_in_order_and_children_before_parents() {
        let mut module = buffer_module();
        for level in 1..=2 {
            module.table_types.push(TableTypeDef {
                buffer: Some(BufferLayout { narrow_bits: None }),
                id: ElemTypeId(level),
                name: format!("level{level}"),
                elem_ty: Type::Table(ElemTypeId(level - 1)),
            });
            module.tables.push(TableDef {
                id: TableId(level),
                name: format!("level{level}"),
                elem_type: ElemTypeId(level),
            });
        }
        let make = |level: u32| {
            let ty = &module.table_types[level as usize].elem_ty;
            TableInstance::new(level, None, vec![("value".into(), ty.clone())], 2)
        };
        let mut root = make(2);
        for i in 0..2 {
            let mut row = make(1);
            for j in 0..2 {
                let mut leaf = make(0);
                leaf.insert(Value::U32(2 * i + j)).expect("leaf");
                row.insert(Value::Table(leaf)).expect("nested owner");
            }
            root.insert(Value::Table(row)).expect("row");
        }
        let mut host = JitHostState::new_with_verify(Arc::new(module), true).expect("host");
        let id = host.register_table(&root).expect("tree");
        // Read the ABI rows independently of the release traversal. Allocation
        // order differs from row order because registration uses a stack.
        let children = |id| {
            let buf = &host.buffers[&id];
            [0, 1].map(|i| {
                let bytes = &buf.data.as_bytes()[buf.range(i, 8).expect("handle")];
                u64::from_ne_bytes(bytes.try_into().expect("handle bytes"))
            })
        };
        let base = |id| host.buffers[&id].data.as_bytes().as_ptr() as usize;
        let mut expected = Vec::new();
        for row in children(id) {
            for leaf in children(row) {
                expected.push(base(leaf));
            }
            expected.push(base(row));
        }
        expected.push(base(id));
        let unique: std::collections::HashSet<_> = expected.iter().collect();
        assert_eq!(unique.len(), 7);
        host.release_tables(&[id, id]);
        assert_eq!(host.shadow.freed_bases(), expected);
        assert!(host.buffers.is_empty());
        assert_eq!((host.drop_count, host.free_count), (0, 0));
    }

    #[test]
    fn release_follows_only_live_owners_after_retain_and_move() {
        use slime_mir::{EnumDef, EnumId, VariantDef};

        let mut m = buffer_module();
        let span = Span::new(0, 0, 1);
        let id = EnumId(0);
        m.enums.push(EnumDef {
            id,
            name: "Row".into(),
            variants: vec![
                VariantDef { name: "Owned".into(), payload: vec![Type::Table(ElemTypeId(0))], span },
                VariantDef { name: "Number".into(), payload: vec![Type::U64], span },
            ],
            is_copy: false,
            span,
        });
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: ElemTypeId(1),
            name: "rows".into(),
            elem_ty: Type::Enum(id),
        });
        m.tables.push(TableDef { id: TableId(1), name: "rows".into(), elem_type: ElemTypeId(1) });
        let mut child = TableInstance::new(0, None, m.soa_columns_for(&Type::U32), 1);
        child.insert(Value::U32(17)).expect("child");
        let mut rows = TableInstance::new(1, None, m.soa_columns_for(&Type::Enum(id)), 3);
        let mut host = JitHostState::new_with_verify(Arc::new(m), true).expect("verified host");
        let external = host.register_table(&child).expect("independent owner");
        // Number has exactly the bits of a live handle at the same ABI offset.
        for (variant, payload) in [
            (0, Value::Table(child.clone())),
            (1, Value::U64(external)),
            (0, Value::Table(child)),
        ] {
            rows.insert(Value::Enum { id, variant, payload: vec![payload] }).expect("row");
        }
        let parent = host.register_table(&rows).expect("parent");
        assert_eq!(host.buffers.len(), 4);
        let buf = host.buffers.get_mut(&parent).expect("parent buffer");
        let dead = buf.retain(&host.module, &[false, true, true], &mut host.shadow).expect("retain");
        assert_eq!(host.release_collections(dead, true), ok());
        assert_eq!(host.buffers.len(), 3);
        let buf = host.buffers.get_mut(&parent).expect("parent buffer");
        let mut moved = Vec::new();
        buf.owned_handles(&host.module, 1..2, &mut moved).expect("survivor");
        buf.pop(HandleValue { table_id: 1, slot: 1, gen: 1 }, std::ptr::null_mut(), &mut host.shadow)
            .expect("move survivor out");
        assert_eq!(host.release_collections([CollectionHandle::Table(parent)], true), ok());
        assert_eq!(host.buffers.len(), 2);
        assert_eq!(host.release_collections(moved, true), ok());
        assert!(host.fetch_table(external).is_some());
        assert_eq!((host.drop_count, host.free_count), (3, 3));

        // A temporary host argument must relinquish all of its nested handles
        // without creating any program-visible drops, even after a second release.
        let temp = host.register_table(&rows).expect("temporary tree");
        host.release_tables(&[temp, temp, external]);
        assert!(host.buffers.is_empty());
        assert_eq!((host.drop_count, host.free_count), (3, 3));
    }

    #[test]
    fn shared_scope_buffer_stays_independent_of_parent_mutation() {
        let m = buffer_module();
        let mut shadow = ShadowVerifier::new(false);
        let mut buf = Buffer::new(&m, 0, Type::U32, 2, &mut shadow).expect("buffer");
        for v in [7u32, 9u32] {
            let raw = v.to_ne_bytes();
            let mut h = [0u8; 12];
            assert_eq!(buf.push(raw.as_ptr(), 4, h.as_mut_ptr(), &mut shadow, &m), Ok(false));
        }
        let snapshot = buf.share_for_scope();
        let changed = 11u32.to_ne_bytes();
        buf.write(0, changed.as_ptr(), 4).expect("write parent");
        let mut read = [0u8; 4];
        snapshot.read(0, read.as_mut_ptr(), 4).expect("read snapshot");
        assert_eq!(u32::from_ne_bytes(read), 7);
        buf.read(0, read.as_mut_ptr(), 4).expect("read parent");
        assert_eq!(u32::from_ne_bytes(read), 11);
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
        // A 2 GiB stride times u32::MAX is still below isize::MAX on 64-bit
        // hosts. One more u64 forces a layout error before any host allocation.
        let oversized = Type::Array(Box::new(Type::U64), (1 << 28) + 1);
        let stride = u64::from(array_elem_stride(&m, &oversized).expect("array stride"));
        assert!(stride * u64::from(u32::MAX) > isize::MAX as u64);
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: big_tt,
            name: "huge_buf".into(),
            elem_ty: oversized,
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

    #[test]
    fn secret_buffer_wipes_on_reserve_pop_remove_retain_and_drop_only_when_unique() {
        let mut m = Module::new("sec_buf");
        let tt = ElemTypeId(0);
        m.table_types.push(TableTypeDef {
            buffer: Some(BufferLayout { narrow_bits: None }),
            id: tt,
            name: "u32_buf".into(),
            elem_ty: Type::U32,
        });
        let mut shadow = ShadowVerifier::new(false);
        let mut buf = Buffer::new(&m, 0, Type::U32, 4, &mut shadow).expect("buf");
        buf.is_secret = true;
        for v in [0x5a5a_5a5au32, 0x5b5b_5b5bu32, 0x5c5c_5c5cu32, 0x5d5d_5d5du32] {
            let mut h = [0u8; 12];
            buf.push(v.to_ne_bytes().as_ptr(), 4, h.as_mut_ptr(), &mut shadow, &m)
                .expect("push");
        }
        // Dropping a shared read-only clone must NOT wipe the live owner's bytes.
        let shared = buf.share_for_scope();
        assert!(shared.is_secret);
        drop(shared);
        assert_eq!(&buf.data.as_bytes()[..4], &0x5a5a_5a5au32.to_ne_bytes());

        // Pop wipes the vacated slot.
        let pop_h = HandleValue { table_id: 0, slot: 3, gen: 1 };
        buf.pop(pop_h, std::ptr::null_mut(), &mut shadow).expect("pop");
        assert_eq!(&buf.data.as_bytes()[12..16], &[0u8; 4]);

        // Remove wipes the newly vacated trailing slot.
        let rem_h = HandleValue { table_id: 0, slot: 0, gen: 1 };
        buf.remove(rem_h, std::ptr::null_mut(), &mut shadow, false).expect("remove");
        assert_eq!(&buf.data.as_bytes()[8..12], &[0u8; 4]);

        // Retain wipes discarded tail slots.
        buf.retain(&m, &[true, false], &mut shadow).expect("retain");
        assert_eq!(&buf.data.as_bytes()[4..8], &[0u8; 4]);

        // Reserve wipes the old backing buffer before dropping it.
        let mut old_ref = buf.data.shared_clone();
        buf.reserve(8, &mut shadow, &m).expect("reserve");
        // Because `old_ref` kept a clone alive during reserve, `volatile_zero_if_unique`
        // safely skipped wiping a shared allocation.
        assert_eq!(&old_ref.as_bytes()[..4], &0x5b5b_5b5bu32.to_ne_bytes());
        drop(buf);
        // Now `old_ref` is unique; calling `volatile_zero_if_unique` clears every byte.
        old_ref.volatile_zero_if_unique();
        assert!(old_ref.as_bytes().iter().all(|&b| b == 0));

        // Exclusive reserve wipes the old backing buffer immediately.
        let mut sec = Buffer::new(&m, 0, Type::U32, 2, &mut shadow).expect("sec");
        sec.is_secret = true;
        let mut h = [0u8; 12];
        sec.push(0x9988_7766u32.to_ne_bytes().as_ptr(), 4, h.as_mut_ptr(), &mut shadow, &m)
            .expect("push");
        let raw_ptr = sec.data.as_bytes().as_ptr();
        let old_len = sec.data.byte_len();
        assert!(old_len >= 8);
        assert_eq!(sec.reserve(8, &mut shadow, &m), Ok(true));
        assert_ne!(sec.data.as_bytes().as_ptr(), raw_ptr);
        assert_eq!(&sec.data.as_bytes()[..4], &0x9988_7766u32.to_ne_bytes());
    }
}
