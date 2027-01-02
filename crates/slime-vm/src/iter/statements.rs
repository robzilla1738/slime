
use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn exec_collection_stmt(
        &mut self,
        frame_idx: usize, stmt: &Statement, caps: &mut dyn CapabilityProvider, tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        match stmt {
            Statement::TableReserve {
                table,
                additional,
                span,
            } => {
                let add = self.eval_operand(frame_idx, additional, *span)?;
                let n = as_u32(&add, *span)?;
                if self.memory_budget.is_active() {
                    let grow_bytes = self.with_table(frame_idx, table, *span, |t| {
                        let needed = t.len().checked_add(n).ok_or(TrapCode::IntegerOverflow)?;
                        if needed > t.capacity {
                            let grow = (needed - t.capacity) as u64;
                            let row = Self::vm_cols_row_bytes(&t.columns)
                                .saturating_add(Self::VM_TABLE_SLOT_BYTES);
                            grow.checked_mul(row).ok_or(TrapCode::OutOfMemory)
                        } else {
                            Ok(0)
                        }
                    })?;
                    self.charge_memory(grow_bytes, *span)?;
                }
                let (did_alloc, was_backed) = self.with_table_mut(frame_idx, table, *span, |t| {
                    let was_backed = t.capacity != 0;
                    Ok((t.reserve(n)?, was_backed))
                })?;
                if did_alloc {
                    let bytes = self.with_table(frame_idx, table, *span, |t| {
                        Ok(layout::table_requested_bytes(self.module, t.table_id, t.capacity))
                    })?;
                    self.free_count += u64::from(was_backed);
                    self.record_alloc(bytes);
                }
            }

            Statement::TableSet {
                table,
                handle,
                value,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                let mut releases = Releases::default();
                self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| {
                    let index = t.resolve_handle(h)?;
                    t.replace_row(index, val, |old| releases.consume(old))
                })?;
                self.account_releases(releases);
            }

            Statement::TableSetAt {
                table,
                dense_index,
                value,
                span,
            } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                let mut releases = Releases::default();
                let module = self.module;
                self.with_table_mut_diag(frame_idx, table, None, Some(idx as u64), *span, |t| {
                    let id = module.tables[t.table_id as usize].elem_type;
                    let elem = &module.table_types[id.index()].elem_ty;
                    // User drop glue has already handled the replaced value.
                    if module.type_needs_drop(elem)
                        && !slime_mir::cleanup::type_has_user_drop(module, &module.user_drops, elem)
                    {
                        t.replace_row(idx as usize, val, |old| releases.consume(old))
                    } else {
                        t.set_at(idx, val)
                    }
                })?;
                self.account_releases(releases);
            }

            Statement::TableRemove {
                table,
                handle,
                dst,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let removed =
                    self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| t.remove_stable(h))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, Value::Bool(removed), *span, tracer)?;
                }
            }

            Statement::TableSwapRemove {
                table,
                handle,
                dst,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let removed =
                    self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| t.swap_remove(h))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, Value::Bool(removed), *span, tracer)?;
                }
            }

            Statement::TableTake {
                table,
                handle,
                swap,
                dst,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let val = self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| {
                    t.take_row(h, *swap)
                })?;
                self.write_place(frame_idx, dst, val, *span, tracer)?;
            }

            Statement::TableRetainMut {
                table,
                callback,
                extra_args,
                span,
            } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let indexed = self.module.functions[callback.index()].table_callback_handle().is_some();
                let orig_len = self.with_table(frame_idx, table, *span, |t| Ok(t.len()))?;
                let mut keep = Vec::with_capacity(orig_len as usize);
                for dense_idx in 0..orig_len {
                    let row = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(dense_idx as usize)))?;
                    let tid = self.alloc_temp(row);
                    let mut cb_args = Vec::with_capacity(1 + usize::from(indexed) + extras.len());
                    if indexed {
                        let id = self.with_table(frame_idx, table, *span, |t| t.handle_at(dense_idx))?;
                        cb_args.push(Value::Handle(id));
                    }
                    cb_args.push(Value::Ref(RefTarget::Temp {
                        id: tid,
                        steps: Vec::new(),
                    }));
                    cb_args.extend(extras.iter().cloned());
                    let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                    let updated = self.take_temp(tid);
                    self.with_table_mut(frame_idx, table, *span, |t| {
                        t.write_row(dense_idx as usize, updated)
                    })?;
                    keep.push(as_bool(&res, *span)?);
                }
                let removed = self.with_table_mut(frame_idx, table, *span, |t| {
                    let removed = Releases::discarded(&t.columns, &keep);
                    t.compact_by_mask(&keep);
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }

            Statement::ColumnsReserve { columns, additional, span } => {
                let n = as_u32(&self.eval_operand(frame_idx, additional, *span)?, *span)?;
                if self.memory_budget.is_active() {
                    let grow_bytes = self.with_columns(frame_idx, columns, *span, |c| {
                        let needed = c.len().checked_add(n).ok_or(TrapCode::IntegerOverflow)?;
                        if needed > c.capacity {
                            let target = c
                                .capacity
                                .checked_mul(2)
                                .map_or(needed, |twice| twice.max(needed));
                            let grow = (target - c.capacity) as u64;
                            grow.checked_mul(Self::vm_cols_row_bytes(&c.columns))
                                .ok_or(TrapCode::OutOfMemory)
                        } else {
                            Ok(0)
                        }
                    })?;
                    self.charge_memory(grow_bytes, *span)?;
                }
                let (did_alloc, was_backed) = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let was_backed = c.capacity != 0;
                    Ok((c.reserve(n)?, was_backed))
                })?;
                if did_alloc {
                    let bytes = self.with_columns(frame_idx, columns, *span, |cols| {
                        Ok(Self::columns_requested_bytes(self.module, cols))
                    })?;
                    self.free_count += u64::from(was_backed);
                    self.record_alloc(bytes);
                }
            }

            Statement::ColumnsClear { columns, span } => {
                let removed = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let removed = Releases::discarded(&c.columns, &[]);
                    c.clear();
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }

            Statement::ColumnsPush { columns, value, span } => {
                let val = self.eval_operand(frame_idx, value, *span)?;
                if self.memory_budget.is_active() {
                    let grow_bytes = self.with_columns(frame_idx, columns, *span, |c| {
                        if c.len() >= c.capacity {
                            let next_cap = c.capacity.saturating_mul(2).max(1);
                            let grow = next_cap.saturating_sub(c.capacity) as u64;
                            grow.checked_mul(Self::vm_cols_row_bytes(&c.columns))
                                .ok_or(TrapCode::OutOfMemory)
                        } else {
                            Ok(0)
                        }
                    })?;
                    self.charge_memory(grow_bytes, *span)?;
                }
                let (did_alloc, was_backed) = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let was_backed = c.capacity != 0;
                    Ok((c.push(val)?, was_backed))
                })?;
                if did_alloc {
                    let bytes = self.with_columns(frame_idx, columns, *span, |cols| {
                        Ok(Self::columns_requested_bytes(self.module, cols))
                    })?;
                    self.free_count += u64::from(was_backed);
                    self.record_alloc(bytes);
                }
            }

            Statement::ColumnsSetAt { columns, index, value, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.set_at(idx, val))?;
            }

            Statement::ColumnsPop { columns, dst, span } => {
                let popped = self.with_columns_mut_diag(frame_idx, columns, Some(0), *span, |c| c.pop())?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, popped, *span, tracer)?;
                } else {
                    self.drop_value(popped);
                }
            }

            Statement::ColumnsRemove { columns, index, dst, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let removed = self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.remove_stable(idx))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, removed, *span, tracer)?;
                } else {
                    self.drop_value(removed);
                }
            }

            Statement::ColumnsSwapRemove { columns, index, dst, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let removed = self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.swap_remove(idx))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, removed, *span, tracer)?;
                } else {
                    self.drop_value(removed);
                }
            }

            Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let orig_len = self.with_columns(frame_idx, columns, *span, |c| Ok(c.len()))?;
                let mut keep = Vec::with_capacity(orig_len as usize);
                for idx in 0..orig_len {
                    let row = self.with_columns(frame_idx, columns, *span, |c| Ok(c.read_row(idx as usize)))?;
                    let tid = self.alloc_temp(row);
                    let mut cb_args = Vec::with_capacity(1 + extras.len());
                    cb_args.push(Value::Ref(RefTarget::Temp { id: tid, steps: Vec::new() }));
                    cb_args.extend(extras.iter().cloned());
                    let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                    let updated = self.take_temp(tid);
                    self.with_columns_mut(frame_idx, columns, *span, |c| c.write_row(idx as usize, updated))?;
                    keep.push(as_bool(&res, *span)?);
                }
                let removed = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let removed = Releases::discarded(&c.columns, &keep);
                    c.compact_by_mask(&keep);
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }

            Statement::ColumnsWithAt {
                columns,
                index,
                mutable,
                callback,
                extra_args,
                dst,
                span,
            } => {
                let idx = self.eval_operand(frame_idx, index, *span)?;
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let row = if let Value::Handle(h) = idx {
                    self.with_table_diag(frame_idx, columns, Some(h), None, *span, |t| t.get(h))?
                } else {
                    let i = as_u32(&idx, *span)?;
                    self.with_columns_diag(frame_idx, columns, Some(i as u64), *span, |c| c.get_at(i))?
                };
                let tid = self.alloc_temp(row);
                let mut cb_args = Vec::with_capacity(1 + extras.len());
                cb_args.push(Value::Ref(RefTarget::Temp { id: tid, steps: Vec::new() }));
                cb_args.extend(extras);
                let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                let updated = self.take_temp(tid);
                if *mutable {
                    if let Value::Handle(h) = idx {
                        self.with_table_mut(frame_idx, columns, *span, |t| t.set(h, updated))?;
                    } else {
                        let i = as_u32(&idx, *span)?;
                        self.with_columns_mut(frame_idx, columns, *span, |c| c.set_at(i, updated))?;
                    }
                }
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, res, *span, tracer)?;
                }
            }

            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                callback,
                extra_args,
                span,
            } => {
                let ha = as_handle(&self.eval_operand(frame_idx, handle_a, *span)?, *span)?;
                let hb = as_handle(&self.eval_operand(frame_idx, handle_b, *span)?, *span)?;
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let (da, db) =
                    self.with_table_diag(frame_idx, table, Some(ha), None, *span, |t| t.resolve_pair_mut(ha, hb))?;
                let row_a = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(da)))?;
                let row_b = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(db)))?;
                let ta = self.alloc_temp(row_a);
                let tb = self.alloc_temp(row_b);
                let mut cb_args = Vec::with_capacity(2 + extras.len());
                cb_args.push(Value::Ref(RefTarget::Temp {
                    id: ta,
                    steps: Vec::new(),
                }));
                cb_args.push(Value::Ref(RefTarget::Temp {
                    id: tb,
                    steps: Vec::new(),
                }));
                cb_args.extend(extras);
                let _ = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                let ua = self.take_temp(ta);
                let ub = self.take_temp(tb);
                self.with_table_mut(frame_idx, table, *span, |t| {
                    t.write_row(da, ua)?;
                    t.write_row(db, ub)
                })?;
            }

            Statement::TableForEachPairMut {
                table,
                callback,
                extra_args,
                span,
            } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let indexed = self.module.functions[callback.index()].table_callback_handle().is_some();
                let len = self.with_table(frame_idx, table, *span, |t| Ok(t.len()))?;
                for i in 0..len {
                    for j in (i + 1)..len {
                        let row_a = self
                            .with_table(frame_idx, table, *span, |t| Ok(t.read_row(i as usize)))?;
                        let row_b = self
                            .with_table(frame_idx, table, *span, |t| Ok(t.read_row(j as usize)))?;
                        let ta = self.alloc_temp(row_a);
                        let tb = self.alloc_temp(row_b);
                        let mut cb_args = Vec::with_capacity((if indexed { 4 } else { 2 }) + extras.len());
                        for (index, temp) in [(i, ta), (j, tb)] {
                            if indexed {
                                let id = self.with_table(frame_idx, table, *span, |t| t.handle_at(index))?;
                                cb_args.push(Value::Handle(id));
                            }
                            cb_args.push(Value::Ref(RefTarget::Temp { id: temp, steps: Vec::new() }));
                        }
                        cb_args.extend(extras.iter().cloned());
                        let _ = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                        let ua = self.take_temp(ta);
                        let ub = self.take_temp(tb);
                        self.with_table_mut(frame_idx, table, *span, |t| {
                            t.write_row(i as usize, ua)?;
                            t.write_row(j as usize, ub)
                        })?;
                    }
                }
            }

            _ => unreachable!("statement routed to wrong operation group"),
        }
        Ok(())
    }
}
