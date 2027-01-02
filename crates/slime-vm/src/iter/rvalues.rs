use crate::patterns::{default_value, step_ref};

use slime_mir::*;

use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn eval_collection_rvalue(
        &mut self,
        frame_idx: usize, rv: &Rvalue, span: Span,
    ) -> Result<Value, VmError> {
        match rv {
            Rvalue::Subslice { place, start, end, .. } => {
                let target = self.make_ref_target(frame_idx, place, span)?;
                let (backing, offset, len) = self.slice_window(&target, span)?;
                let target = backing.unwrap_or(target);
                let (Value::U64(lo), Value::U64(hi)) = (
                    self.eval_operand(frame_idx, start, span)?,
                    self.eval_operand(frame_idx, end, span)?,
                ) else {
                    return Err(VmError::Runtime("expected u64 slice bounds".into()));
                };
                if lo > hi {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::SliceRange,
                        lo,
                        hi,
                        "",
                        span,
                    ));
                }
                if hi > len as u64 {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::Bounds,
                        hi,
                        len as u64,
                        "",
                        span,
                    ));
                }
                Ok(Value::Slice { target, start: offset + lo as usize, len: (hi - lo) as usize })
            }

            Rvalue::Len(place) => {
                let target = self.make_ref_target(frame_idx, place, span)?;
                self.inspect_target(&target, span, |root, path| {
                    let len = match step_ref(root, path, span)? {
                        Value::Array(a) => a.len(),
                        Value::Slice { len, .. } => *len,
                        Value::Table(t) => t.len() as usize,
                        Value::Columns(c) => c.len() as usize,
                        Value::ColumnsView { len, .. } => *len as usize,
                        _ => return Err(VmError::Runtime("Len on unsupported value".into())),
                    };
                    Ok(Value::U32(len as u32))
                })
            }

            Rvalue::TableNew { table_id, capacity } => {
                let cap = as_u32(&self.eval_operand(frame_idx, capacity, span)?, span)?;
                let tdef = self
                    .module
                    .tables
                    .get(table_id.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid table id {:?}", table_id)))?;
                let tt = &self.module.table_types[tdef.elem_type.index()];
                let sid = match tt.elem_ty {
                    Type::Struct(sid) if tt.buffer.is_none() => Some(sid),
                    _ => None,
                };
                let cols = if tt.buffer.is_some() {
                    vec![("value".into(), tt.elem_ty.clone())]
                } else {
                    self.module.soa_columns_for(&tt.elem_ty)
                };
                let charged = if cap > 0 {
                    let row_bytes = cols
                        .iter()
                        .map(|(_, ty)| Self::vm_type_bytes_in(self.module, ty, 0))
                        .fold(0u64, u64::saturating_add)
                        .saturating_add(Self::VM_TABLE_SLOT_BYTES);
                    let total = slime_mir::checked_alloc_bytes(cap as u64, row_bytes)
                        .map_err(|err| self.alloc_error_to_trap(err, span))?;
                    self.charge_memory(total, span)?;
                    total
                } else {
                    0
                };
                let mut owner = match TableInstance::try_new(table_id.0, sid, cols, cap) {
                    Ok(owner) => owner,
                    Err(code) => {
                        if charged > 0 {
                            self.release_memory(charged);
                        }
                        return Err(self.record_trap(code, TrapOperandKind::Oom, cap as u64, self.max_memory_bytes, "out of memory allocating table", span));
                    }
                };
                if cap > 0 {
                    self.record_alloc(layout::table_requested_bytes(self.module, table_id.0, owner.capacity));
                    if self.module.is_buffer_copy(*table_id) {
                        self.buffer_copies = self.buffer_copies.saturating_add(1);
                    }
                }
                if tt.buffer.is_none() {
                    owner.arena_id = self.next_arena_id;
                    self.next_arena_id = self.next_arena_id.wrapping_add(1).max(1);
                }
                if let Some(trace) = &mut self.collection_trace {
                    owner.collection_id = trace.create(CollectionId::Table);
                }
                Ok(Value::Table(owner))
            }

            Rvalue::ColumnsNew { elem_type, capacity } => {
                let cap = as_u32(&self.eval_operand(frame_idx, capacity, span)?, span)?;
                let tt = self
                    .module
                    .table_types
                    .get(elem_type.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid columns elem type {:?}", elem_type)))?;
                let sid = match tt.elem_ty {
                    Type::Struct(sid) => Some(sid),
                    _ => None,
                };
                let cols = self.module.soa_columns_for(&tt.elem_ty);
                let charged = if cap > 0 {
                    let row_bytes = cols
                        .iter()
                        .map(|(_, ty)| Self::vm_type_bytes_in(self.module, ty, 0))
                        .fold(0u64, u64::saturating_add);
                    let total = slime_mir::checked_alloc_bytes(cap as u64, row_bytes)
                        .map_err(|err| self.alloc_error_to_trap(err, span))?;
                    self.charge_memory(total, span)?;
                    total
                } else {
                    0
                };
                let mut owner = match ColumnsInstance::try_new(sid, cols, cap) {
                    Ok(owner) => owner,
                    Err(code) => {
                        if charged > 0 {
                            self.release_memory(charged);
                        }
                        return Err(self.record_trap(code, TrapOperandKind::Oom, cap as u64, self.max_memory_bytes, "out of memory allocating columns", span));
                    }
                };
                if cap > 0 {
                    self.record_alloc(Self::columns_requested_bytes(self.module, &owner));
                }
                if let Some(trace) = &mut self.collection_trace {
                    owner.collection_id = trace.create(CollectionId::Columns);
                }
                Ok(Value::Columns(owner))
            }

            Rvalue::ColumnsLen { columns } => {
                let len = self.with_columns(frame_idx, columns, span, |c| Ok(c.len()))?;
                Ok(Value::U32(len))
            }

            Rvalue::ColumnsCap { columns } => {
                let cap = self.with_columns(frame_idx, columns, span, |c| Ok(c.capacity))?;
                Ok(Value::U32(cap))
            }

            Rvalue::ColumnsTryPush { columns, value, result_enum } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                let ok = self.with_columns_mut(frame_idx, columns, span, |c| c.try_push(val))?;
                if ok {
                    Ok(Value::Enum { id: *result_enum, variant: 0, payload: vec![Value::Unit] })
                } else {
                    let err_payload = self
                        .module
                        .enums
                        .get(result_enum.index())
                        .and_then(|e| e.variants.get(1))
                        .map(|v| v.payload.iter().map(|ty| default_value(self.module, ty)).collect())
                        .unwrap_or_default();
                    Ok(Value::Enum { id: *result_enum, variant: 1, payload: err_payload })
                }
            }

            Rvalue::ColumnsGetAt { columns, index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, span)?, span)?;
                self.with_columns_diag(frame_idx, columns, Some(idx as u64), span, |c| c.get_at(idx))
            }

            Rvalue::ColumnsProject { columns, fields, .. } => {
                let len = self.with_columns(frame_idx, columns, span, |c| Ok(c.len()))?;
                let owner = self.make_ref_target(frame_idx, columns, span)?;
                Ok(Value::ColumnsView {
                    owner: Box::new(owner),
                    fields: fields.clone(),
                    len,
                })
            }

            Rvalue::ColumnsViewLen { view } => {
                let Value::ColumnsView { len, .. } = self.read_place(frame_idx, view, span)? else {
                    return Err(VmError::Runtime("expected ColumnsView".into()));
                };
                Ok(Value::U32(len))
            }

            Rvalue::ColumnsViewField { view, field_pos } => {
                let Value::ColumnsView { owner, fields, len } = self.read_place(frame_idx, view, span)? else {
                    return Err(VmError::Runtime("expected ColumnsView".into()));
                };
                let Some(&col_idx) = fields.get(*field_pos as usize) else {
                    return Err(VmError::Runtime("column field_pos out of bounds".into()));
                };
                Ok(Value::Slice {
                    target: RefTarget::ColumnSlice { owner, col_idx, steps: Vec::new() },
                    start: 0,
                    len: len as usize,
                })
            }

            Rvalue::TableIntoColumns { table } => {
                let rt = self.make_ref_target(frame_idx, table, span)?;
                let val = self.take_target_value(&rt, span, "table local uninitialized")?;
                let Value::Table(tbl) = val else {
                    return Err(VmError::Runtime("expected Table value".into()));
                };
                Ok(Value::Columns(tbl.into_columns()))
            }

            Rvalue::ColumnsIntoTable { columns, table_id } => {
                let rt = self.make_ref_target(frame_idx, columns, span)?;
                let val = self.take_target_value(&rt, span, "columns local uninitialized")?;
                let Value::Columns(cols) = val else {
                    return Err(VmError::Runtime("expected Columns value".into()));
                };
                if cols.capacity.max(cols.len) > 0 {
                    self.record_alloc(u64::from(cols.capacity.max(cols.len)) * 16);
                }
                let mut owner = cols.into_table(table_id.0);
                let tdef = &self.module.tables[table_id.index()];
                if self.module.table_types[tdef.elem_type.index()].buffer.is_none() {
                    owner.arena_id = self.next_arena_id;
                    self.next_arena_id = self.next_arena_id.wrapping_add(1).max(1);
                }
                Ok(Value::Table(owner))
            }

            Rvalue::FreezeBuffer { table } => {
                let bytes = self.with_table_mut(frame_idx, table, span, |t| {
                    if let Some(ref arc) = t.frozen {
                        return Ok(std::sync::Arc::clone(arc));
                    }
                    let mut raw = Vec::with_capacity(t.len() as usize);
                    for i in 0..t.len() {
                        match t.get_at(i)? {
                            Value::U32(b) => raw.push(b as u8),
                            Value::U64(b) => raw.push(b as u8),
                            Value::I32(b) => raw.push(b as u8),
                            _ => return Err(TrapCode::Panic),
                        }
                    }
                    let arc: std::sync::Arc<[u8]> = std::sync::Arc::from(raw);
                    t.frozen = Some(std::sync::Arc::clone(&arc));
                    Ok(arc)
                })?;
                let len = bytes.len();
                Ok(Value::Slice {
                    target: RefTarget::StaticBytes { bytes, steps: Vec::new() },
                    start: 0,
                    len,
                })
            }

            Rvalue::SliceOffset { base, sub } => {
                let bt = self.make_ref_target(frame_idx, base, span)?;
                let st = self.make_ref_target(frame_idx, sub, span)?;
                let (b_back, b_start, b_len) = self.slice_window(&bt, span)?;
                let (s_back, s_start, s_len) = self.slice_window(&st, span)?;
                let b_root = b_back.unwrap_or(bt);
                let s_root = s_back.unwrap_or(st);
                let same_provenance = match (&b_root, &s_root) {
                    (
                        RefTarget::StaticBytes { bytes: a, steps: sa },
                        RefTarget::StaticBytes { bytes: b, steps: sb },
                    ) => std::sync::Arc::ptr_eq(a, b) && sa == sb,
                    _ => b_root == s_root,
                };
                if !same_provenance
                    || s_start < b_start
                    || s_len > b_len
                    || (s_start - b_start) > b_len - s_len
                {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::Bounds,
                        s_start as u64,
                        b_len as u64,
                        "",
                        span,
                    ));
                }
                Ok(Value::U64((s_start - b_start) as u64))
            }

            Rvalue::BufferView { table, .. } => {
                let len = self.with_table(frame_idx, table, span, |t| Ok(t.len()))?;
                let target = self.make_ref_target(frame_idx, table, span)?;
                Ok(Value::Slice { target, start: 0, len: len as usize })
            }

            Rvalue::TableMetric { table, metric } => {
                let value = self.with_table(frame_idx, table, span, |t| Ok(t.metric(*metric)))?;
                Ok(Value::U32(value))
            }
            Rvalue::BufferCapacity { table } => {
                let capacity = self.with_table(frame_idx, table, span, |t| Ok(t.capacity))?;
                Ok(Value::U32(capacity))
            }
            Rvalue::TableLen { table } => {
                let len = self.with_table(frame_idx, table, span, |t| Ok(t.len()))?;
                Ok(Value::U32(len))
            }

            Rvalue::TableContains { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                let has = self.with_table(frame_idx, table, span, |t| Ok(t.contains(h)))?;
                Ok(Value::Bool(has))
            }

            Rvalue::TableInsert { table, value } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                if self.memory_budget.is_active() {
                    let grow_bytes = self.with_table(frame_idx, table, span, |t| {
                        if t.free_list.is_empty() && t.len() >= t.capacity {
                            let next_cap = t.capacity.saturating_mul(2).max(1);
                            let grow = next_cap.saturating_sub(t.capacity) as u64;
                            let row = Self::vm_cols_row_bytes(&t.columns).saturating_add(Self::VM_TABLE_SLOT_BYTES);
                            grow.checked_mul(row).ok_or(TrapCode::OutOfMemory)
                        } else {
                            Ok(0)
                        }
                    })?;
                    self.charge_memory(grow_bytes, span)?;
                }
                let ((h, did_alloc), was_backed) =
                    self.with_table_mut(frame_idx, table, span, |t| {
                        let was_backed = t.capacity != 0;
                        Ok((t.insert(val)?, was_backed))
                    })?;
                if did_alloc {
                    let bytes = self.with_table(frame_idx, table, span, |t| {
                        Ok(layout::table_requested_bytes(self.module, t.table_id, t.capacity))
                    })?;
                    self.free_count += u64::from(was_backed);
                    self.record_alloc(bytes);
                }
                Ok(Value::Handle(h))
            }

            Rvalue::TableTryInsert {
                table,
                value,
                result_enum,
            } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                let maybe_h = if self.with_table(frame_idx, table, span, |t| Ok(t.has_spare_row()))? {
                    self.with_table_mut(frame_idx, table, span, |t| t.try_insert(val))?
                } else {
                    // The call consumes its argument on both paths.
                    self.drop_value(val);
                    None
                };
                match maybe_h {
                    Some(h) => Ok(Value::Enum {
                        id: *result_enum,
                        variant: 0,
                        payload: vec![Value::Handle(h)],
                    }),
                    None => {
                        let err_payload = self
                            .module
                            .enums
                            .get(result_enum.index())
                            .and_then(|e| e.variants.get(1))
                            .map(|v| {
                                v.payload
                                    .iter()
                                    .map(|ty| default_value(self.module, ty))
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(Value::Enum {
                            id: *result_enum,
                            variant: 1,
                            payload: err_payload,
                        })
                    }
                }
            }

            Rvalue::TableGet { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                let module = self.module;
                let row = self.with_table_diag(frame_idx, table, Some(h), None, span, |t| {
                    let id = module.tables[t.table_id as usize].elem_type;
                    if module.type_needs_drop(&module.table_types[id.index()].elem_ty) {
                        t.resolve_handle(h)?;
                        Ok(None)
                    } else {
                        t.get(h).map(Some)
                    }
                })?;
                match row {
                    Some(value) => Ok(value),
                    None => Ok(Value::Ref(RefTarget::TableRow {
                        owner: Box::new(self.make_ref_target(frame_idx, table, span)?),
                        slot: h.slot,
                        row_steps: Vec::new(),
                    })),
                }
            }

            Rvalue::TableGetMut { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                let slot = self.with_table_diag(frame_idx, table, Some(h), None, span, |t| {
                    let _ = t.resolve_handle(h)?;
                    Ok(h.slot)
                })?;
                let owner = self.make_ref_target(frame_idx, table, span)?;
                Ok(Value::Ref(RefTarget::TableRow {
                    owner: Box::new(owner),
                    slot,
                    row_steps: Vec::new(),
                }))
            }

            Rvalue::TableGetAt { table, dense_index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, span)?, span)?;
                self.with_table_diag(frame_idx, table, None, Some(idx as u64), span, |t| t.get_at(idx))
            }

            Rvalue::TableHandleAt { table, dense_index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, span)?, span)?;
                let h = self.with_table_diag(frame_idx, table, None, Some(idx as u64), span, |t| t.handle_at(idx))?;
                Ok(Value::Handle(h))
            }

            _ => unreachable!("rvalue routed to wrong operation group"),
        }
    }
}

impl<'m> Vm<'m> {
    pub(crate) const VM_TABLE_SLOT_BYTES: u64 =
        std::mem::size_of::<u32>() as u64 + std::mem::size_of::<crate::SlotEntry>() as u64;

    pub(crate) fn vm_type_bytes_in(module: &Module, ty: &Type, depth: u32) -> u64 {
        if depth > 64 {
            return std::mem::size_of::<Value>() as u64;
        }
        match ty {
            Type::Unit => 0,
            Type::Bool => 1,
            Type::I32 | Type::U32 | Type::F32 => 4,
            Type::I64 | Type::U64 | Type::F64 | Type::Vec2 => 8,
            Type::Vec3 => 12,
            Type::Vec4 => 16,
            Type::Mat4 => 64,
            Type::Array(elem, len) => Self::vm_type_bytes_in(module, elem, depth + 1)
                .max(1)
                .saturating_mul(*len as u64),
            Type::Tuple(elems) => elems
                .iter()
                .map(|t| Self::vm_type_bytes_in(module, t, depth + 1))
                .fold(0u64, u64::saturating_add),
            Type::Struct(sid) => module
                .structs
                .get(sid.index())
                .map_or(std::mem::size_of::<Value>() as u64, |sd| {
                    sd.fields
                        .iter()
                        .map(|f| Self::vm_type_bytes_in(module, &f.ty, depth + 1))
                        .fold(0u64, u64::saturating_add)
                }),
            Type::Enum(eid) => module
                .enums
                .get(eid.index())
                .map_or(std::mem::size_of::<Value>() as u64, |ed| {
                    ed.variants
                        .iter()
                        .map(|v| {
                            v.payload
                                .iter()
                                .map(|t| Self::vm_type_bytes_in(module, t, depth + 1))
                                .fold(0u64, u64::saturating_add)
                        })
                        .max()
                        .unwrap_or(0)
                        .saturating_add(4)
                }),
            _ => std::mem::size_of::<Value>() as u64,
        }
    }

    pub(crate) fn columns_requested_bytes(module: &Module, cols: &ColumnsInstance) -> u64 {
        let width = match cols.struct_id {
            Some(id) => module.structs[id.index()].fields.iter()
                .map(|f| layout::allocation_width(module, &f.ty))
                .fold(0, u64::saturating_add),
            None => Self::vm_cols_row_bytes(&cols.columns),
        };
        width.saturating_mul(u64::from(cols.capacity))
    }

    pub(crate) fn vm_cols_row_bytes(cols: &[ColumnData]) -> u64 {
        cols.iter()
            .map(|c| match c {
                ColumnData::Unit(_) => 0,
                ColumnData::Bool(_) => 1,
                ColumnData::I32(_) | ColumnData::U32(_) | ColumnData::F32(_) => 4,
                ColumnData::I64(_) | ColumnData::U64(_) | ColumnData::F64(_) | ColumnData::Vec2(_) => 8,
                ColumnData::Vec3(_) => 12,
                ColumnData::Vec4(_) => 16,
                ColumnData::Mat4(_) => 64,
                ColumnData::Generic(_) => std::mem::size_of::<Value>() as u64,
            })
            .fold(0u64, u64::saturating_add)
    }
}
