
use slime_mir::*;

use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn make_ref_target(
        &self,
        frame_idx: usize,
        place: &Place,
        span: Span,
    ) -> Result<RefTarget, VmError> {
        let frame = &self.frames[frame_idx];
        let decl = &self.module.functions[frame.func_id.index()].locals[place.local.index()];
        let (mut target, ty, projections) = match place.projections.split_first() {
            Some((Projection::Deref, rest)) => {
                let (Some(Value::Ref(target)), Type::Ref { inner, .. }) =
                    (&frame.locals[place.local.index()], &decl.ty)
                else {
                    return Err(VmError::Runtime("cannot deref non-ref".into()));
                };
                (target.clone(), inner.as_ref(), rest)
            }
            _ => (RefTarget::Local { frame: frame_idx, local: place.local.0, steps: Vec::new() },
                &decl.ty, place.projections.as_slice()),
        };
        let mut tail = self.eval_steps(frame_idx, projections, span)?;
        let slice_index_pos = if ty.is_slice() && matches!(tail.first(), Some(RefStep::Index(_))) {
            Some(0)
        } else if tail.len() > 1 {
            tail.iter().position(|s| matches!(s, RefStep::Index(_)))
        } else {
            None
        };
        if let Some(pos) = slice_index_pos {
            let prefix_target = if pos == 0 {
                target.clone()
            } else {
                let mut pt = target.clone();
                match &mut pt {
                    RefTarget::StaticBytes { steps, .. }
                    | RefTarget::Local { steps, .. }
                    | RefTarget::TableRow { row_steps: steps, .. }
                    | RefTarget::Temp { steps, .. }
                    | RefTarget::Heap { steps, .. }
                    | RefTarget::Shared { steps, .. }
                    | RefTarget::ColumnSlice { steps, .. } => steps.extend_from_slice(&tail[..pos]),
                }
                pt
            };
            if let (Some(storage), start, len) = self.slice_window(&prefix_target, span)? {
                let RefStep::Index(index) = &mut tail[pos] else {
                    unreachable!("checked index step");
                };
                if *index >= len {
                    return Err(trap(
                        TrapCode::OutOfBounds,
                        &format_trap_detail(
                            TrapOperandKind::Bounds,
                            *index as u64,
                            len as u64,
                            TrapCode::OutOfBounds,
                            "",
                        ),
                        span,
                    ));
                }
                *index += start;
                if !matches!(
                    storage,
                    RefTarget::StaticBytes { .. } | RefTarget::ColumnSlice { .. }
                ) {
                    let slot = self.inspect_target(&storage, span, |root, path| {
                        let Value::Table(t) = step_ref(root, path, span)? else {
                            return Ok(None);
                        };
                        t.handle_at(*index as u32)
                            .map(|h| Some(h.slot))
                            .map_err(|code| trap(code, "invalid buffer index", span))
                    })?;
                    if let Some(slot) = slot {
                        return Ok(RefTarget::TableRow {
                            owner: Box::new(storage),
                            slot,
                            row_steps: tail[pos + 1..].to_vec(),
                        });
                    }
                }
                target = storage;
                tail.drain(..pos);
            }
        }
        match &mut target {
            RefTarget::StaticBytes { steps, .. }
            | RefTarget::Local { steps, .. }
            | RefTarget::TableRow { row_steps: steps, .. }
            | RefTarget::Temp { steps, .. }
            | RefTarget::Heap { steps, .. }
            | RefTarget::Shared { steps, .. }
            | RefTarget::ColumnSlice { steps, .. } => steps.extend(tail),
        }
        Ok(target)
    }
    fn initialized_local(&self, frame: usize, local: usize) -> Result<&Value, VmError> {
        self.frames[frame].locals[local]
            .as_ref()
            .ok_or_else(|| VmError::Runtime("read of uninitialized/moved local".into()))
    }

    pub(crate) fn read_place(&self, frame_idx: usize, place: &Place, span: Span) -> Result<Value, VmError> {
        // Neither a local nor a direct field needs an owned reference path.
        // Keep vector lanes and aggregate bounds on the same checked reader.
        match place.projections.as_slice() {
            [] => self.initialized_local(frame_idx, place.local.index()).cloned(),
            [Projection::Field(field)] => {
                let root = self.initialized_local(frame_idx, place.local.index())?;
                step_read(root, &[RefStep::Field(*field)], span)
            }
            _ => {
                let rt = self.make_ref_target(frame_idx, place, span)?;
                self.read_ref_target(&rt, span)
            }
        }
    }
    pub(crate) fn read_ref_target(&self, rt: &RefTarget, span: Span) -> Result<Value, VmError> {
        self.inspect_target(rt, span, |root, path| step_read(root, path, span))
    }
    pub(crate) fn slice_window(&self, rt: &RefTarget, span: Span) -> Result<(Option<RefTarget>, usize, usize), VmError> {
        self.inspect_target(rt, span, |root, path| match step_ref(root, path, span)? {
            Value::Array(a) => Ok((None, 0, a.len())),
            Value::Slice { target, start, len } => Ok((Some(target.clone()), *start, *len)),
            _ => Err(VmError::Runtime("expected array or slice".into())),
        })
    }
    pub(crate) fn inspect_target<T>(
        &self,
        rt: &RefTarget,
        span: Span,
        inspect: impl FnOnce(&Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        let mut once = Some(inspect);
        self.inspect_target_dyn(rt, span, &mut |v, steps| {
            match once.take() {
                Some(f) => f(v, steps),
                None => Err(VmError::Runtime("inspect_target called twice".into())),
            }
        })
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn inspect_target_dyn<T>(
        &self,
        rt: &RefTarget,
        span: Span,
        inspect: &mut dyn FnMut(&Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        match rt {
            RefTarget::StaticBytes { bytes, steps } => {
                let [RefStep::Index(i)] = steps.as_slice() else {
                    return Err(VmError::Runtime("expected a string byte index".into()));
                };
                let byte = bytes.get(*i).ok_or_else(|| trap(TrapCode::OutOfBounds, "string index", span))?;
                inspect(&Value::U32(u32::from(*byte)), &[])
            }
            RefTarget::Local {
                frame,
                local,
                steps,
            } => {
                inspect(self.initialized_local(*frame, *local as usize)?, steps)
            }
            RefTarget::Temp { id, steps } => {
                let root = self
                    .temp_cells
                    .get(id)
                    .ok_or_else(|| VmError::Trap {
                        code: TrapCode::StaleHandle,
                        message: "temp cell expired".into(),
                        span,
                    })?;
                inspect(root, steps)
            }
            RefTarget::Heap { alloc_id, steps } => {
                let root = self.heap_cells.get(alloc_id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "heap allocation already dropped".into(),
                    span,
                })?;
                inspect(root, steps)
            }
            RefTarget::Shared { handle, steps } => {
                let Some((_, _, Some(root))) = self.shared_cells.get(handle) else {
                    return Err(VmError::Trap {
                        code: TrapCode::StaleHandle,
                        message: "Shared<T> deref on dropped handle".into(),
                        span,
                    });
                };
                inspect(root, steps)
            }
            RefTarget::TableRow {
                owner,
                slot,
                row_steps,
            } => {
                let slot = *slot;
                self.inspect_target_dyn(owner, span, &mut |root, path| {
                    let Value::Table(tbl) = step_ref(root, path, span)? else {
                        return Err(VmError::Runtime("expected table".into()));
                    };
                    let dense = live_slot_dense_idx(tbl, slot, span)?;
                    if tbl.struct_id.is_none() && tbl.columns.len() == 1 {
                        if let ColumnData::Generic(vals) = &tbl.columns[0] {
                            return inspect(&vals[dense], row_steps);
                        }
                    } else if tbl.struct_id.is_some() {
                        if let Some((RefStep::Field(f), rest)) = row_steps.split_first() {
                            if let Some(col) = tbl.columns.get(*f as usize) {
                                if let ColumnData::Generic(vals) = col {
                                    return inspect(&vals[dense], rest);
                                }
                                let elem = col.get(dense);
                                let res = inspect(&elem, rest);
                                dismantle_value(elem);
                                return res;
                            }
                        }
                    }
                    let row = tbl.read_row(dense);
                    let res = inspect(&row, row_steps);
                    dismantle_value(row);
                    res
                })
            }
            RefTarget::ColumnSlice { owner, col_idx, steps } => {
                let Some((RefStep::Index(row_idx), rest)) = steps.split_first() else {
                    return Err(VmError::Runtime("expected index into column slice".into()));
                };
                let row_idx = *row_idx;
                let col_idx = *col_idx as usize;
                self.inspect_target_dyn(owner, span, &mut |root, path| {
                    let Value::Columns(cols) = step_ref(root, path, span)? else {
                        return Err(VmError::Runtime("expected Columns".into()));
                    };
                    if row_idx >= cols.len as usize {
                        return Err(trap(TrapCode::OutOfBounds, "column index out of bounds", span));
                    }
                    if let ColumnData::Generic(vals) = &cols.columns[col_idx] {
                        return inspect(&vals[row_idx], rest);
                    }
                    let elem = cols.columns[col_idx].get(row_idx);
                    let res = inspect(&elem, rest);
                    dismantle_value(elem);
                    res
                })
            }
        }
    }
    pub(crate) fn mutate_target<T>(
        &mut self,
        rt: &RefTarget,
        span: Span,
        mutate: impl FnOnce(&mut Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        let mut once = Some(mutate);
        self.mutate_target_dyn(rt, span, &mut |v, steps| match once.take() {
            Some(f) => f(v, steps),
            None => Err(VmError::Runtime("mutate_target called twice".into())),
        })
    }
    #[allow(clippy::type_complexity)]
    pub(crate) fn mutate_target_dyn<T>(
        &mut self,
        rt: &RefTarget,
        span: Span,
        mutate: &mut dyn FnMut(&mut Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        match rt {
            RefTarget::StaticBytes { .. } => {
                Err(trap(TrapCode::AliasedPairMut, "immutable string", span))
            }
            RefTarget::Local { frame, local, steps } => {
                let root = self.frames[*frame].locals[*local as usize]
                    .as_mut()
                    .ok_or_else(|| VmError::Runtime("write through uninit local".into()))?;
                mutate(root, steps)
            }
            RefTarget::Temp { id, steps } => {
                let root = self.temp_cells.get_mut(id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "temp cell expired".into(),
                    span,
                })?;
                mutate(root, steps)
            }
            RefTarget::Heap { alloc_id, steps } => {
                let root = self.heap_cells.get_mut(alloc_id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "heap allocation already dropped".into(),
                    span,
                })?;
                mutate(root, steps)
            }
            RefTarget::Shared { .. } => {
                Err(VmError::Runtime("cannot mutate through Shared<T> view".into()))
            }
            RefTarget::TableRow { owner, slot, row_steps } => {
                let slot = *slot;
                self.mutate_target_dyn(owner, span, &mut |root, path| {
                    let Value::Table(ref mut tbl) = step_mut(root, path, span)? else {
                        return Err(VmError::Runtime("expected table".into()));
                    };
                    let dense = live_slot_dense_idx(tbl, slot, span)?;
                    let mut row = tbl.read_row(dense);
                    let out = mutate(&mut row, row_steps)?;
                    tbl.write_row(dense, row)
                        .map_err(|code| trap(code, code.as_str(), span))?;
                    Ok(out)
                })
            }
            RefTarget::ColumnSlice { owner, col_idx, steps } => {
                let Some((RefStep::Index(row_idx), rest)) = steps.split_first() else {
                    return Err(VmError::Runtime("expected index into column slice".into()));
                };
                let row_idx = *row_idx;
                let col_idx = *col_idx as usize;
                self.mutate_target_dyn(owner, span, &mut |root, path| {
                    let Value::Columns(ref mut cols) = step_mut(root, path, span)? else {
                        return Err(VmError::Runtime("expected Columns".into()));
                    };
                    if row_idx >= cols.len as usize {
                        return Err(trap(TrapCode::OutOfBounds, "column index out of bounds", span));
                    }
                    let mut elem = cols.columns[col_idx].get(row_idx);
                    let out = mutate(&mut elem, rest)?;
                    cols.columns[col_idx]
                        .set(row_idx, elem)
                        .map_err(|code| trap(code, code.as_str(), span))?;
                    Ok(out)
                })
            }
        }
    }
    pub(crate) fn take_target_value(
        &mut self,
        rt: &RefTarget,
        span: Span,
        uninit_msg: &str,
    ) -> Result<Value, VmError> {
        if let RefTarget::Local { frame, local, steps } = rt {
            if steps.is_empty() {
                return self.frames[*frame].locals[*local as usize]
                    .take()
                    .ok_or_else(|| VmError::Runtime(uninit_msg.into()));
            }
        }
        self.mutate_target(rt, span, |root, steps| {
            let slot = step_mut(root, steps, span)?;
            Ok(std::mem::replace(slot, Value::Unit))
        })
    }
    fn overwrite_local(&mut self, frame: usize, slot: usize, val: Value) {
        if let Some(prev) = self.frames[frame].locals[slot].replace(val) {
            dismantle_value(prev);
        }
    }

    pub(crate) fn write_place(
        &mut self,
        frame_idx: usize,
        place: &Place,
        val: Value,
        span: Span,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        // A tracer can inspect or filter every assignment, including
        // temporaries. Bypass target resolution only when no hook is present.
        if tracer.is_none() && place.is_plain_local() {
            self.overwrite_local(frame_idx, place.local.index(), val);
            return Ok(());
        }
        let rt = self.make_ref_target(frame_idx, place, span)?;
        let fid = self.frames[frame_idx].func_id;
        let trace = tracer.as_deref_mut().is_some_and(|hook| {
            let temporary = match &rt {
                RefTarget::Local { frame, local, .. } => {
                    self.module.functions[self.frames[*frame].func_id.index()].locals[*local as usize].is_temporary
                }
                _ => true,
            };
            hook.wants_write(temporary, &val)
        });
        let traced_new = trace.then(|| val.clone());
        let old = if trace {
            self.read_ref_target(&rt, span).ok()
        } else {
            None
        };
        match &rt {
            RefTarget::Local { frame, local, steps } if steps.is_empty() => {
                self.overwrite_local(*frame, *local as usize, val);
            }
            _ => {
                let replaced = self.mutate_target(&rt, span, |root, steps| {
                    if steps.is_empty() {
                        Ok(Some(std::mem::replace(root, val)))
                    } else {
                        step_replace(root, steps, val, span).map(Some)
                    }
                })?;
                if let Some(prev) = replaced {
                    dismantle_value(prev);
                }
            }
        }
        if let Some(hook) = tracer.as_deref_mut().filter(|_| trace) {
            let target = match &rt {
                RefTarget::Local { frame, local, steps } => {
                    let owner = &self.frames[*frame];
                    let decl = &self.module.functions[owner.func_id.index()].locals[*local as usize];
                    Some(WriteTarget {
                        frame: owner.invocation,
                        slot: *local,
                        name: resolved_path(self.module, decl.name.clone(), &decl.ty, steps),
                    })
                }
                _ => None,
            };
            let local_name = self.module.functions[fid.index()].locals[place.local.index()].name.clone();
            let field_path = place
                .projections
                .iter()
                .map(|p| match p {
                    Projection::Field(i) => format!(".{}", i),
                    Projection::Index(l) => match &self.frames[frame_idx].locals[l.index()] {
                        Some(Value::U32(i)) => format!("[{i}]"),
                        Some(Value::U64(i)) => format!("[{i}]"),
                        Some(Value::I32(i)) => format!("[{i}]"),
                        Some(Value::I64(i)) => format!("[{i}]"),
                        _ => "[?]".to_owned(),
                    },
                    Projection::Deref => ".*".into(),
                    Projection::Downcast(v) => format!("@{}", v),
                })
                .collect::<String>();
            hook.on_write(WriteEvent {
                task_id: self.task_id,
                tick: self.tick,
                frame: self.frames[frame_idx].invocation,
                target,
                span,
                func: fid,
                local_name,
                field_path,
                old_value: old,
                new_value: traced_new.unwrap_or(Value::Unit),
            });
        }
        Ok(())
    }
    pub(crate) fn eval_steps(
        &self,
        frame_idx: usize,
        projs: &[Projection],
        span: Span,
    ) -> Result<Vec<RefStep>, VmError> {
        let mut steps = Vec::with_capacity(projs.len());
        for p in projs {
            match p {
                Projection::Field(i) => steps.push(RefStep::Field(*i)),
                Projection::Downcast(v) => steps.push(RefStep::Downcast(*v)),
                Projection::Index(idx_local) => {
                    let iv = self.frames[frame_idx].locals[idx_local.index()]
                        .as_ref()
                        .ok_or_else(|| VmError::Runtime("uninitialized index local".into()))?;
                    let idx = match iv {
                        Value::U32(x) => *x as usize,
                        Value::U64(x) => *x as usize,
                        Value::I32(x) if *x >= 0 => *x as usize,
                        Value::I64(x) if *x >= 0 => *x as usize,
                        _ => {
                            return Err(VmError::Trap {
                                code: TrapCode::OutOfBounds,
                                message: "negative or invalid index".into(),
                                span,
                            })
                        }
                    };
                    steps.push(RefStep::Index(idx));
                }
                Projection::Deref => {
                    return Err(VmError::Runtime("unexpected Deref in eval_steps".into()));
                }
            }
        }
        Ok(steps)
    }
    pub(crate) fn eval_operand(
        &mut self,
        frame_idx: usize,
        op: &Operand,
        span: Span,
    ) -> Result<Value, VmError> {
        match op {
            Operand::Const(c) => Ok(const_to_value(c)),
            Operand::FuncRef(fid) => Ok(Value::Func(*fid)),
            Operand::Copy(p) => self.read_place(frame_idx, p, span),
            Operand::Move(p) => {
                // The ownership pass treats a Move of Copy data as a read.
                // Check the projected type: an owning aggregate can contain
                // scalars that remain readable after a field access.
                let function = &self.module.functions[self.frames[frame_idx].func_id.index()];
                let copy = if p.is_plain_local() {
                    self.module.is_type_copy(&function.locals[p.local.index()].ty)
                } else {
                    let (ty, _) = slime_mir::place_type(self.module, function, p)
                        .map_err(VmError::Runtime)?;
                    self.module.is_type_copy(&ty)
                };
                if copy {
                    return self.read_place(frame_idx, p, span);
                }
                if p.is_plain_local() {
                    let val = self.frames[frame_idx].locals[p.local.index()]
                        .take()
                        .ok_or_else(|| VmError::Runtime("reading uninitialized/moved local".into()))?;
                    Ok(val)
                } else {
                    let rt = self.make_ref_target(frame_idx, p, span)?;
                    self.take_target_value(&rt, span, "reading uninitialized/moved local")
                }
            }
        }
    }
}
pub(crate) fn live_slot_dense_idx(tbl: &TableInstance, slot: u32, span: Span) -> Result<usize, VmError> {
    let entry = tbl.slots.get(slot as usize).ok_or_else(|| VmError::Trap {
        code: TrapCode::StaleHandle,
        message: "slot out of bounds".into(),
        span,
    })?;
    if !entry.alive {
        return Err(VmError::Trap {
            code: TrapCode::StaleHandle,
            message: "row no longer alive".into(),
            span,
        });
    }
    Ok(entry.dense_idx as usize)
}
pub(crate) fn step_ref<'a>(mut cur: &'a Value, steps: &[RefStep], span: Span) -> Result<&'a Value, VmError> {
    for step in steps {
        match (cur, step) {
            (Value::Struct { fields, .. }, RefStep::Field(i)) => {
                cur = fields
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("struct field OOB".into()))?;
            }
            (Value::Tuple(elems), RefStep::Field(i)) => {
                cur = elems
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("tuple field OOB".into()))?;
            }
            (Value::Enum { variant, payload, .. }, RefStep::Downcast(v)) => {
                if *variant != *v {
                    return Err(VmError::Trap {
                        code: TrapCode::InvalidEnumTag,
                        message: format_trap_detail(
                            TrapOperandKind::InvalidEnumTag,
                            *variant as u64,
                            *v as u64,
                            TrapCode::InvalidEnumTag,
                            "",
                        ),
                        span,
                    });
                }
                let _ = payload;
            }
            (Value::Enum { payload, .. }, RefStep::Field(i)) => {
                cur = payload
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("enum payload OOB".into()))?;
            }
            (Value::Array(elems), RefStep::Index(i)) => {
                let len = elems.len();
                cur = elems.get(*i).ok_or_else(|| VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    message: format_trap_detail(
                        TrapOperandKind::Bounds,
                        *i as u64,
                        len as u64,
                        TrapCode::OutOfBounds,
                        "",
                    ),
                    span,
                })?;
            }
            _ => return Err(VmError::Runtime("invalid projection step".into())),
        }
    }
    Ok(cur)
}
pub(crate) fn step_read(cur: &Value, steps: &[RefStep], span: Span) -> Result<Value, VmError> {
    if steps.len() == 1 {
        if let RefStep::Field(_) | RefStep::Index(_) = steps[0] {
            let idx = match steps[0] {
                RefStep::Field(i) => i as usize,
                RefStep::Index(i) => i,
                _ => unreachable!(),
            };
            match cur {
                Value::Vec2(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })
                }
                Value::Vec3(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })
                }
                Value::Vec4(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })
                }
                Value::Mat4(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })
                }
                _ => {}
            }
        }
    }
    if steps.len() >= 2 {
        let last = steps[steps.len() - 1];
        if let RefStep::Field(_) | RefStep::Index(_) = last {
            let parent = step_ref(cur, &steps[..steps.len() - 1], span)?;
            if matches!(
                parent,
                Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Mat4(_)
            ) {
                return step_read(parent, &[last], span);
            }
        }
    }
    Ok(step_ref(cur, steps, span)?.clone())
}
pub(crate) fn step_mut<'a>(
    mut cur: &'a mut Value,
    steps: &[RefStep],
    span: Span,
) -> Result<&'a mut Value, VmError> {
    for step in steps {
        // Downcasting validates the tag without changing the base address.
        // The next field projection selects the active payload slot.
        if matches!(step, RefStep::Downcast(_)) {
            step_ref(cur, std::slice::from_ref(step), span)?;
            continue;
        }
        match (cur, step) {
            (Value::Struct { fields, .. }, RefStep::Field(i)) => {
                cur = fields
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("struct field OOB".into()))?;
            }
            (Value::Tuple(elems), RefStep::Field(i)) => {
                cur = elems
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("tuple field OOB".into()))?;
            }
            (Value::Enum { payload, .. }, RefStep::Field(i)) => {
                cur = payload
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("enum payload OOB".into()))?;
            }
            (Value::Array(elems), RefStep::Index(i)) => {
                let len = elems.len();
                cur = elems.get_mut(*i).ok_or_else(|| VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    message: format_trap_detail(
                        TrapOperandKind::Bounds,
                        *i as u64,
                        len as u64,
                        TrapCode::OutOfBounds,
                        "",
                    ),
                    span,
                })?;
            }
            _ => return Err(VmError::Runtime("invalid mutable projection step".into())),
        }
    }
    Ok(cur)
}
pub(crate) fn step_replace(cur: &mut Value, steps: &[RefStep], val: Value, span: Span) -> Result<Value, VmError> {
    if !steps.is_empty() {
        let last = steps[steps.len() - 1];
        if let RefStep::Field(i) = last {
            let parent = step_mut(cur, &steps[..steps.len() - 1], span)?;
            match parent {
                Value::Vec2(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Vec3(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Vec4(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Mat4(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                _ => {
                    let slot = step_mut(parent, &[last], span)?;
                    return Ok(std::mem::replace(slot, val));
                }
            }
        }
        if let RefStep::Index(i) = last {
            let parent = step_mut(cur, &steps[..steps.len() - 1], span)?;
            match parent {
                Value::Vec2(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Vec3(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Vec4(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                Value::Mat4(v) => {
                    let f = as_f32(&val, span)?;
                    let slot = v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })?;
                    return Ok(Value::F32(std::mem::replace(slot, f)));
                }
                _ => {
                    let slot = step_mut(parent, &[last], span)?;
                    return Ok(std::mem::replace(slot, val));
                }
            }
        }
    }
    let slot = step_mut(cur, steps, span)?;
    Ok(std::mem::replace(slot, val))
}
