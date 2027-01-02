use super::super::*;

pub(crate) fn is_zero_const_operand(op: &Operand) -> bool {
    match op {
        Operand::Const(
            ConstValue::U32(0)
            | ConstValue::I32(0)
            | ConstValue::U64(0)
            | ConstValue::I64(0)
            | ConstValue::Bool(false),
        ) => true,
        Operand::Const(ConstValue::F32(v)) => v.to_bits() == 0,
        Operand::Const(ConstValue::F64(v)) => v.to_bits() == 0,
        _ => false,
    }
}

// Count the initialized bytes, independent of ABI padding. Only numeric
// fields in their ordinary storage representation are eligible.
fn numeric_bytes(m: &Module, ty: &Type) -> Option<u32> {
    match ty {
        Type::I32 | Type::U32 | Type::F32 | Type::I64 | Type::U64 | Type::F64 => {
            Some(llvm_type_size_align(m, ty, Target::Native).0)
        }
        Type::Array(elem, n) => numeric_bytes(m, elem)?.checked_mul(*n),
        Type::Struct(id) => m.structs[id.index()].fields.iter().enumerate().try_fold(
            0u32,
            |bytes, (i, field)| {
                if m.field_narrow_shape(*id, i).is_some() {
                    return None;
                }
                bytes.checked_add(numeric_bytes(m, &field.ty)?)
            },
        ),
        _ => None,
    }
}

impl<'a> FnEmitter<'a> {
    // Win64 returns these records through an explicit destination pointer.
    // Copying padding, owned fields or narrowed values needs different handling.
    pub(super) fn bulk_record(&self, ty: &Type) -> bool {
        abi::is_win64(self.opts)
            && self.coro_mode.is_none()
            && self.outline_ctx.is_none()
            && !self.m.contains_secrets
            && matches!(ty, Type::Struct(_))
            && is_large_copy_type(self.m, ty, self.opts.target)
            // Numeric storage can still own a resource through user-defined
            // drop metadata. Moves must clear both direct and nested owners.
            && !self.m.type_needs_drop(ty)
            && numeric_bytes(self.m, ty) == Some(llvm_type_size_align(self.m, ty, self.opts.target).0)
    }

    fn construct_record(
        &mut self,
        place: &Place,
        ty: &Type,
        id: slime_mir::StructId,
        operands: &[Operand],
    ) -> Result<bool, CodegenError> {
        if !place.is_plain_local()
            || place.local.index() < self.f.param_count
            || ty != &Type::Struct(id)
            || !self.bulk_record(ty)
            || self.place_narrow_shape(place).is_some()
        {
            return Ok(false);
        }
        // Every read must be independent of the destination. A projection
        // could alias an earlier field or trap after a partially visible write.
        let fields = &self.m.structs[id.index()].fields;
        if operands.len() != fields.len() {
            return Ok(false);
        }
        for (field, op) in fields.iter().zip(operands) {
            match op {
                Operand::Const(c) if c.ty() == field.ty => {}
                Operand::Copy(p) | Operand::Move(p)
                    if p.is_plain_local()
                        && p.local != place.local
                        && self.f.locals[p.local.index()].ty == field.ty
                        && self.place_narrow_shape(p).is_none() => {}
                _ => return Ok(false),
            }
        }
        for (i, op) in operands.iter().enumerate() {
            let field = place.clone().field(i as u32);
            let (dest, field_ty) = self.place_address(&field, view::Access::Write)?;
            if let Operand::Copy(src) | Operand::Move(src) = op {
                if is_large_copy_type(self.m, &field_ty, self.opts.target) {
                    let (ptr, _) = self.emit_place_ptr(src)?;
                    self.emit_copy_type(&dest, &ptr, &field_ty, None, false);
                    continue;
                }
            }
            let (value, _) = self.eval_operand(op)?;
            self.store_value(&dest, &field_ty, &value);
        }
        self.finish_writes(false);
        Ok(true)
    }

    pub(crate) fn emit_type_size_i64(&mut self, ty: &Type, shape: Option<&NarrowShape>) -> String {
        let lty = shaped_storage_type(self.m, ty, shape);
        let sz_p = self.next_tmp();
        let sz = self.next_tmp();
        let _ = writeln!(self.out, "  {sz_p} = getelementptr {lty}, ptr null, i32 1");
        let _ = writeln!(self.out, "  {sz} = ptrtoint ptr {sz_p} to i64");
        sz
    }

    pub(crate) fn emit_copy_type(&mut self, dst: &str, src: &str, ty: &Type, shape: Option<&NarrowShape>, overlapping: bool) {
        let sz = self.emit_type_size_i64(ty, shape);
        let intrinsic = if overlapping { "memmove" } else { "memcpy" };
        let _ = writeln!(
            self.out,
            "  call void @llvm.{intrinsic}.p0.p0.i64(ptr {dst}, ptr {src}, i64 {sz}, i1 false)"
        );
    }

    pub(crate) fn emit_zero_type(&mut self, ptr: &str, ty: &Type, shape: Option<&NarrowShape>) {
        let sz = self.emit_type_size_i64(ty, shape);
        let _ = writeln!(
            self.out,
            "  call void @llvm.memset.p0.p0.i64(ptr {ptr}, i8 0, i64 {sz}, i1 false)"
        );
    }

    pub(crate) fn emit_zero_type_volatile(&mut self, ptr: &str, ty: &Type, shape: Option<&NarrowShape>) {
        let sz = self.emit_type_size_i64(ty, shape);
        let _ = writeln!(
            self.out,
            "  call void @llvm.memset.p0.p0.i64(ptr {ptr}, i8 0, i64 {sz}, i1 true)"
        );
    }

    pub(crate) fn ensure_alloc_bytes_slot(&mut self, idx: usize) -> String {
        if let Some(slot) = &self.alloc_bytes[idx] {
            return slot.clone();
        }
        let slot = format!("%alloc_sz_{idx}");
        let _ = writeln!(self.scratch, "  {slot} = alloca i64, align 8");
        let _ = writeln!(self.scratch, "  store i64 0, ptr {slot}, align 8");
        self.alloc_bytes[idx] = Some(slot.clone());
        slot
    }

    pub(crate) fn emit_secret_ref_wipe(&mut self, idx: usize, ptr: &str) {
        if !self.m.contains_secrets {
            return;
        }
        let slot = self.ensure_alloc_bytes_slot(idx);
        let bytes = self.next_tmp();
        let ptr_nz = self.next_tmp();
        let bytes_nz = self.next_tmp();
        let do_wipe = self.next_tmp();
        let wipe_lbl = self.next_lbl("ref_wipe");
        let done_lbl = self.next_lbl("ref_wipe_done");
        let _ = writeln!(self.out, "  {bytes} = load i64, ptr {slot}, align 8");
        let _ = writeln!(self.out, "  {ptr_nz} = icmp ne ptr {ptr}, null");
        let _ = writeln!(self.out, "  {bytes_nz} = icmp ne i64 {bytes}, 0");
        let _ = writeln!(self.out, "  {do_wipe} = and i1 {ptr_nz}, {bytes_nz}");
        let _ = writeln!(self.out, "  br i1 {do_wipe}, label %{wipe_lbl}, label %{done_lbl}");
        let _ = writeln!(self.out, "{wipe_lbl}:");
        let _ = writeln!(
            self.out,
            "  call void @llvm.memset.p0.p0.i64(ptr {ptr}, i8 0, i64 {bytes}, i1 true)"
        );
        let _ = writeln!(self.out, "  br label %{done_lbl}");
        let _ = writeln!(self.out, "{done_lbl}:");
    }

    // Only follow owned fields. References always leave destruction to the owner.
    // Delegate Table/Columns drops to named helper functions so recursive
    // heap-backed types (Vec<Rec<T>>, table<Rec<T>>, columns<Rec<T>>) emit
    // finite LLVM IR and destroy nested trees cleanly without compiler recursion.
    pub(crate) fn emit_table_drops(&mut self, ptr: &str, ty: &Type) {
        let fields: Vec<_> = match ty {
            Type::Table(id) => {
                let def = &self.m.table_types[id.index()];
                if def.buffer.is_some() && !self.m.type_needs_drop(&def.elem_ty) {
                    if self.m.contains_secrets {
                        let shape = self
                            .m
                            .buffer_narrow_shape(*id)
                            .filter(|_| self.opts.target == Target::Native);
                        let elem_sz = shaped_storage_layout(
                            self.m,
                            &def.elem_ty,
                            self.opts.target,
                            shape.as_ref(),
                        )
                        .0;
                        let _ = writeln!(
                            self.out,
                            "  call void @__slime_secret_free_buf(ptr {ptr}, i64 {elem_sz})"
                        );
                    } else {
                        let data = self.next_tmp();
                        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr}");
                        let _ = writeln!(self.out, "  call void @__slime_free(ptr {data})");
                    }
                    let _ = writeln!(self.out, "  store %slime.Buffer zeroinitializer, ptr {ptr}");
                    return;
                }
                if self.m.type_needs_drop(&def.elem_ty) {
                    let _ = writeln!(self.out, "  call void @__slime_drop_tbl_{}(ptr {ptr})", id.0);
                    return;
                }
                let columns = table_storage_cols(self.m, id.0, &def.elem_ty, self.opts.target, self.layouts).len();
                let _ = writeln!(self.out, "  call void @__slime_tbl_drop(ptr {ptr}, i32 {columns})");
                return;
            }
            Type::Columns(id) => {
                let elem_ty = &self.m.table_types[id.index()].elem_ty;
                if self.m.type_needs_drop(elem_ty) {
                    let _ = writeln!(self.out, "  call void @__slime_drop_col_{}(ptr {ptr})", id.0);
                    return;
                }
                let columns = self.layouts.columns(self.m, id.0, self.opts.target).len();
                let _ = writeln!(self.out, "  call void @__slime_col_drop(ptr {ptr}, i32 {columns})");
                return;
            }
            Type::Array(elem, count) => {
                // A dedicated latch keeps the phi predecessor stable even when an
                // element's drop branches (nested arrays and enum variants).
                if *count == 0 || !self.m.type_needs_drop(elem) {
                    return;
                }
                let init = self.next_lbl("drop_init");
                let body = self.next_lbl("drop_element");
                let latch = self.next_lbl("drop_latch");
                let done = self.next_lbl("drop_done");
                let index = self.next_tmp();
                let next = self.next_tmp();
                let child = self.next_tmp();
                let more = self.next_tmp();
                let layout = llvm_type(self.m, ty);
                let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{body}\n{body}:");
                let _ = writeln!(self.out, "  {index} = phi i32 [0, %{init}], [{next}, %{latch}]");
                let _ = writeln!(self.out, "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {index}");
                self.emit_table_drops(&child, elem);
                let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                let _ = writeln!(self.out, "  {next} = add i32 {index}, 1");
                let _ = writeln!(self.out, "  {more} = icmp ult i32 {next}, {count}");
                let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}\n{done}:");
                return;
            }
            Type::Enum(id) => {
                let variants = &self.m.enums[id.index()].variants;
                let invalid = self.next_lbl("drop_invalid");
                let done = self.next_lbl("drop_done");
                let tag = self.next_tmp();
                let _ = writeln!(self.out, "  {tag} = load i32, ptr {ptr}");
                let _ = writeln!(self.out, "  switch i32 {tag}, label %{invalid} [");
                let mut arms = Vec::new();
                for (i, variant) in variants.iter().enumerate() {
                    let label = if variant.payload.iter().any(|t| self.m.type_needs_drop(t)) {
                        let label = self.next_lbl("drop_variant");
                        arms.push((label.clone(), &variant.payload));
                        label
                    } else {
                        done.clone()
                    };
                    let _ = writeln!(self.out, "    i32 {i}, label %{label}");
                }
                let _ = writeln!(self.out, "  ]\n{invalid}:");
                self.emit_trap(TrapCode::InvalidEnumTag);
                for (label, fields) in arms {
                    let payload = self.next_tmp();
                    let _ = writeln!(self.out, "{label}:");
                    let _ = writeln!(self.out,
                        "  {payload} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                    let mut offset = 0;
                    for field in fields {
                        let (size, align) = llvm_type_size_align(self.m, field, self.opts.target);
                        if size == 0 {
                            continue;
                        }
                        offset = align_up(offset, align);
                        if self.m.type_needs_drop(field) {
                            let child = self.next_tmp();
                            let _ = writeln!(self.out, "  {child} = getelementptr i8, ptr {payload}, i32 {offset}");
                            self.emit_table_drops(&child, field);
                        }
                        offset += size;
                    }
                    let _ = writeln!(self.out, "  br label %{done}");
                }
                let _ = writeln!(self.out, "{done}:");
                return;
            }
            Type::Struct(id) => self.m.structs[id.index()].fields.iter().map(|f| &f.ty).collect(),
            Type::Tuple(fields) => fields.iter().collect(),
            _ => return,
        };
        for (index, field) in fields.into_iter().enumerate() {
            if self.m.type_needs_drop(field) {
                let child = self.next_tmp();
                let layout = llvm_type(self.m, ty);
                let _ = writeln!(self.out,
                    "  {child} = getelementptr {layout}, ptr {ptr}, i32 0, i32 {index}");
                self.emit_table_drops(&child, field);
            }
        }
    }

    pub(crate) fn emit_stmt(&mut self, stmt: &Statement) -> Result<(), CodegenError> {
        match stmt {
            Statement::Assign { place, rvalue, .. } => {
                // Canonical cross-backend evaluation order (matches VM & Cranelift):
                // evaluate `rvalue` BEFORE resolving `place` so traps on the RHS precede LHS traps.
                let (lhs_ty, _) = place_type(self.m, self.f, place)
                    .map_err(CodegenError::new)?;
                if let Rvalue::Aggregate { kind: AggregateKind::Struct(id), operands } = rvalue {
                    if self.construct_record(place, &lhs_ty, *id, operands)? {
                        return Ok(());
                    }
                }
                // Initialize large zeroed buffers directly in their storage
                // width on both native and wasm32. Building one SSA insert per
                // element is quadratic in LLVM and bloats generated binaries.
                if let Rvalue::Aggregate { kind: AggregateKind::Array(_), operands } = rvalue {
                    if is_large_copy_type(self.m, &lhs_ty, self.opts.target)
                        && operands.iter().all(is_zero_const_operand)
                    {
                        let (ptr, ty) = self.place_address(place, view::Access::Write)?;
                        let lhs_shape = self.place_narrow_shape(place);
                        self.emit_zero_type(&ptr, &ty, lhs_shape.as_ref());
                        self.finish_writes(false);
                        return Ok(());
                    }
                }
                if let Rvalue::Use(op @ (Operand::Copy(src) | Operand::Move(src))) = rvalue {
                    let src_shape = self.place_narrow_shape(src);
                    let lhs_shape = self.place_narrow_shape(place);
                    if is_large_copy_type(self.m, &lhs_ty, self.opts.target)
                        && src_shape == lhs_shape
                        && place_type(self.m, self.f, src).ok().is_some_and(|(st, _)| st == lhs_ty)
                    {
                        let (src_ptr, actual_ty) = self.emit_place_ptr(src)?;
                        let (lhs_ptr, _) = self.place_address(place, view::Access::Write)?;
                        let disjoint = place.is_plain_local()
                            && src.is_plain_local()
                            && place.local != src.local;
                        self.emit_copy_type(&lhs_ptr, &src_ptr, &actual_ty, lhs_shape.as_ref(), !disjoint);
                        if matches!(op, Operand::Move(_))
                            && self.m.type_needs_drop(&actual_ty)
                            && place != src
                        {
                            let ne = self.next_tmp();
                            let do_zero = self.next_lbl("mv_zero");
                            let done = self.next_lbl("mv_done");
                            let _ = writeln!(self.out, "  {ne} = icmp ne ptr {lhs_ptr}, {src_ptr}");
                            let _ = writeln!(self.out, "  br i1 {ne}, label %{do_zero}, label %{done}");
                            let _ = writeln!(self.out, "{do_zero}:");
                            self.emit_zero_type(&src_ptr, &actual_ty, src_shape.as_ref());
                            let _ = writeln!(self.out, "  br label %{done}");
                            let _ = writeln!(self.out, "{done}:");
                        }
                        self.finish_writes(false);
                        return Ok(());
                    }
                }
                if let Rvalue::Borrow { place: source, mutable } = rvalue {
                    if *mutable && source.is_plain_local() {
                        self.canonical_float_locals.remove(&source.local);
                    }
                    if self.opts.target == Target::Native && place.is_plain_local() {
                        self.borrow_shapes.insert(place.local, self.place_narrow_shape(source));
                    }
                }
                self.last_alloc_bytes = None;
                let val = self.emit_rvalue(rvalue, &lhs_ty)?;
                let (lhs_ptr, actual_ty) = self.place_address(place, view::Access::Write)?;
                if let Rvalue::Alloc { .. } = rvalue {
                    if place.is_plain_local() {
                        let idx = place.local.index();
                        self.alloc_locals[idx] = true;
                        if let Some(bytes) = self.last_alloc_bytes.take() {
                            let slot = self.ensure_alloc_bytes_slot(idx);
                            let _ = writeln!(self.out, "  store i64 {bytes}, ptr {slot}, align 8");
                        }
                    }
                }
                self.store_place(place, &lhs_ptr, &actual_ty, &val);
                if place.is_plain_local() {
                    if self.is_canonical_float_value(&val, &actual_ty) {
                        self.canonical_float_locals.insert(place.local);
                    } else {
                        self.canonical_float_locals.remove(&place.local);
                    }
                }
                self.finish_writes(false);
            }
            Statement::WriteGlobal { global, value, .. } => {
                let (v, ty) = self.eval_operand(value)?;
                self.store_value(&format!("@global_{}", global.0), &ty, &v);
            }
            Statement::TableReserve {
                table, additional, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableReserve expects Table"));
                };
                let (add, _) = self.eval_operand(additional)?;
                self.emit_set_site_id(TrapCode::OutOfMemory, TrapOperandKind::Oom, "", "table reserve");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_reserve(ptr {}, i32 {})",
                    etid.0, tptr, add
                );
            }
            Statement::TableSet {
                table,
                handle,
                value,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSet expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table set");
                let didx = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    didx, tptr, h
                );
                if self.m.type_needs_drop(&vty) {
                    let row_lty = llvm_type(self.m, &vty);
                    let old_buf = self.next_tmp();
                    let old_val = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {old_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {old_val} = call {row_lty} @__slime_tbl{}_read_at(ptr {tptr}, i32 {didx})", etid.0);
                    let _ = writeln!(self.out, "  store {row_lty} {old_val}, ptr {old_buf}");
                    let _ = writeln!(self.out, "  call void @__slime_drop_elem_tbl_{}(ptr {old_buf})", etid.0);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0,
                    tptr,
                    didx,
                    llvm_type(self.m, &vty),
                    v
                );
            }
            Statement::TableSetAt {
                table,
                dense_index,
                value,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSetAt expects Table"));
                };
                let (idx, _) = self.eval_operand(dense_index)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_table_bounds_check(&tptr, &idx);
                if self.m.type_needs_drop(&vty)
                    && !slime_mir::cleanup::type_has_user_drop(self.m, &self.m.user_drops, &vty)
                {
                    let row_lty = llvm_type(self.m, &vty);
                    let old_buf = self.next_tmp();
                    let old_val = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {old_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {old_val} = call {row_lty} @__slime_tbl{}_read_at(ptr {tptr}, i32 {idx})", etid.0);
                    let _ = writeln!(self.out, "  store {row_lty} {old_val}, ptr {old_buf}");
                    let _ = writeln!(self.out, "  call void @__slime_drop_elem_tbl_{}(ptr {old_buf})", etid.0);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0,
                    tptr,
                    idx,
                    llvm_type(self.m, &vty),
                    v
                );
            }
            Statement::TableRemove {
                table, handle, dst, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableRemove expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::WrongTable, TrapOperandKind::WrongTable, "", "table remove");
                let tt = &self.m.table_types[etid.index()];
                let drop_arg = if tt.buffer.is_none() && self.m.type_needs_drop(&tt.elem_ty) {
                    ", i1 true"
                } else {
                    ""
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl{}_remove(ptr {}, %slime.Handle {}{})",
                    res, etid.0, tptr, h, drop_arg
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                }
            }
            Statement::TableSwapRemove {
                table, handle, dst, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableSwapRemove expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                self.emit_set_site_id(TrapCode::WrongTable, TrapOperandKind::WrongTable, "", "table swap_remove");
                let tt = &self.m.table_types[etid.index()];
                let drop_arg = if tt.buffer.is_none() && self.m.type_needs_drop(&tt.elem_ty) {
                    ", i1 true"
                } else {
                    ""
                };
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl{}_swap_remove(ptr {}, %slime.Handle {}{})",
                    res, etid.0, tptr, h, drop_arg
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                }
            }
            Statement::TableTake {
                table, handle, swap, dst, ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableTake expects Table"));
                };
                let (h, _) = self.eval_operand(handle)?;
                let tt = &self.m.table_types[etid.index()];
                let elem_ty = &tt.elem_ty;
                let is_buf = tt.buffer.is_some();
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table take");
                let didx = self.next_tmp();
                if is_buf {
                    let _ = writeln!(self.out, "  {didx} = extractvalue %slime.Handle {h}, 1");
                } else {
                    let _ = writeln!(
                        self.out,
                        "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                        didx, tptr, h
                    );
                }
                let row = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    row,
                    llvm_type(self.m, elem_ty),
                    etid.0,
                    tptr,
                    didx
                );
                let (dp, dt) = self.emit_place_ptr(dst)?;
                self.store_place(dst, &dp, &dt, &row);
                let drop_arg = if !is_buf && self.m.type_needs_drop(elem_ty) {
                    ", i1 false"
                } else {
                    ""
                };
                let suffix = if *swap { "swap_remove" } else { "remove" };
                let ignored = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i1 @__slime_tbl{}_{}(ptr {}, %slime.Handle {}{})",
                    ignored, etid.0, suffix, tptr, h, drop_arg
                );
            }
            Statement::TableRetainMut {
                table,
                callback,
                extra_args,
                ..
            } => {
                table_retain::emit_table_retain_mut(self, table, callback, extra_args)?;
            }
            Statement::ColumnsReserve {
                columns, additional, ..
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsReserve expects Columns"));
                };
                let (add, _) = self.eval_operand(additional)?;
                self.emit_set_site_id(TrapCode::IntegerOverflow, TrapOperandKind::AddU32, "", "columns reserve");
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_reserve(ptr {cptr}, i32 {add})",
                    etid.0
                );
            }
            Statement::ColumnsClear { columns, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsClear expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let len_p = self.next_tmp();
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                if self.m.type_needs_drop(&elem_ty) {
                    let len = self.next_tmp();
                    let row_buf = self.next_tmp();
                    let row_lty = llvm_type(self.m, &elem_ty);
                    let init = self.next_lbl("col_clr_init");
                    let check = self.next_lbl("col_clr_chk");
                    let body = self.next_lbl("col_clr_body");
                    let latch = self.next_lbl("col_clr_latch");
                    let done = self.next_lbl("col_clr_done");
                    let idx = self.next_tmp();
                    let more = self.next_tmp();
                    let rv = self.next_tmp();
                    let next = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                    let _ = writeln!(self.out, "  br label %{init}\n{init}:\n  br label %{check}\n{check}:");
                    let _ = writeln!(self.out, "  {idx} = phi i32 [ 0, %{init} ], [ {next}, %{latch} ]");
                    let _ = writeln!(self.out, "  {more} = icmp ult i32 {idx}, {len}");
                    let _ = writeln!(self.out, "  br i1 {more}, label %{body}, label %{done}");
                    let _ = writeln!(self.out, "{body}:");
                    let _ = writeln!(
                        self.out,
                        "  {rv} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                        etid.0
                    );
                    let _ = writeln!(self.out, "  store {row_lty} {rv}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                    let _ = writeln!(self.out, "  br label %{latch}\n{latch}:");
                    let _ = writeln!(self.out, "  {next} = add i32 {idx}, 1");
                    let _ = writeln!(self.out, "  br label %{check}\n{done}:");
                }
                let _ = writeln!(self.out, "  store i32 0, ptr {len_p}{}", self.tbaa.hdr_suffix());
            }
            Statement::ColumnsPush { columns, value, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsPush expects Columns"));
                };
                let (v, vty) = self.eval_operand(value)?;
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_push(ptr {cptr}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
            }
            Statement::ColumnsSetAt {
                columns,
                index,
                value,
                ..
            } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsSetAt expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let (idx, _) = self.eval_operand(index)?;
                let (v, vty) = self.eval_operand(value)?;
                self.emit_columns_bounds_check(&cptr, &idx);
                if self.m.type_needs_drop(&elem_ty) {
                    let row_lty = llvm_type(self.m, &elem_ty);
                    let old = self.next_tmp();
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(
                        self.out,
                        "  {old} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {idx})",
                        etid.0
                    );
                    let _ = writeln!(self.out, "  store {row_lty} {old}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_col{}_write_at(ptr {cptr}, i32 {idx}, {} {v})",
                    etid.0,
                    llvm_type(self.m, &vty)
                );
            }
            Statement::ColumnsPop { columns, dst, .. } => {
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsPop expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let empty = self.next_tmp();
                let bad = self.next_lbl("col_pop_oob");
                let ok = self.next_lbl("col_pop_ok");
                let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {empty} = icmp eq i32 {len}, 0");
                let _ = writeln!(self.out, "  br i1 {empty}, label %{bad}, label %{ok}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{bad}:");
                if self.opts.trap_mode == TrapMode::TrapSite {
                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "0", "0", "", "columns pop");
                } else {
                    self.emit_trap(TrapCode::OutOfBounds);
                }
                let _ = writeln!(self.out, "{ok}:");
                let nlen = self.next_tmp();
                let res = self.next_tmp();
                let _ = writeln!(self.out, "  {nlen} = sub i32 {len}, 1");
                let _ = writeln!(self.out, "  store i32 {nlen}, ptr {len_p}{}", self.tbaa.hdr_suffix());
                let _ = writeln!(self.out, "  {res} = call {row_lty} @__slime_col{}_read_at(ptr {cptr}, i32 {nlen})", etid.0);
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                } else if self.m.type_needs_drop(&elem_ty) {
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  store {row_lty} {res}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
            }
            Statement::ColumnsRemove {
                columns,
                index,
                dst,
                ..
            }
            | Statement::ColumnsSwapRemove {
                columns,
                index,
                dst,
                ..
            } => {
                let is_swap = matches!(stmt, Statement::ColumnsSwapRemove { .. });
                let (cptr, Type::Columns(etid)) = self.emit_place_ptr(columns)? else {
                    return Err(CodegenError::new("ColumnsRemove expects Columns"));
                };
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let (idx, _) = self.eval_operand(index)?;
                let helper = if is_swap { "swap_remove" } else { "remove" };
                self.emit_set_site_id(TrapCode::OutOfBounds, TrapOperandKind::Bounds, "", "columns remove");
                let res = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {res} = call {row_lty} @__slime_col{}_{helper}(ptr {cptr}, i32 {idx})",
                    etid.0
                );
                if let Some(d) = dst {
                    let (dp, dt) = self.emit_place_ptr(d)?;
                    self.store_place(d, &dp, &dt, &res);
                } else if self.m.type_needs_drop(&elem_ty) {
                    let row_buf = self.next_tmp();
                    let _ = writeln!(self.scratch, "  {row_buf} = alloca {row_lty}");
                    let _ = writeln!(self.out, "  store {row_lty} {res}, ptr {row_buf}");
                    self.emit_table_drops(&row_buf, &elem_ty);
                }
            }
            Statement::ColumnsRetainMut {
                columns,
                callback,
                extra_args,
                ..
            } => {
                let mut pending = std::mem::take(self.pending_retain_fns);
                let res = columns::emit_columns_retain_mut(
                    self,
                    columns,
                    callback,
                    extra_args,
                    &mut pending,
                );
                *self.pending_retain_fns = pending;
                res?;
            }
            Statement::ColumnsWithAt {
                columns,
                index,
                mutable,
                callback,
                extra_args,
                dst,
                ..
            } => {
                columns::emit_columns_with_at(
                    self,
                    columns,
                    index,
                    *mutable,
                    callback,
                    extra_args,
                    dst.as_ref(),
                )?;
            }
            Statement::Swap { a, b, .. } => {
                let (pa, ta, sa) = self.resolve_place_shaped(a, view::Access::Exchange, &mut None)?;
                let (pb, tb, sb) = self.resolve_place_shaped(b, view::Access::Exchange, &mut None)?;
                let va = self.load_resolved(a, &pa, &ta, sa, false);
                let vb = self.load_resolved(b, &pb, &tb, sb, false);
                self.store_place(a, &pa, &ta, &vb);
                self.store_place(b, &pb, &tb, &va);
                self.finish_writes(false);
            }
            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                callback,
                extra_args,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TablePairMut expects Table"));
                };
                let cb = &self.m.functions[callback.index()];
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let (ha, _) = self.eval_operand(handle_a)?;
                let (hb, _) = self.eval_operand(handle_b)?;
                self.emit_set_site_id(TrapCode::StaleHandle, TrapOperandKind::Generation, "", "table pair_mut");
                let da = self.next_tmp();
                let db = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    da, tptr, ha
                );
                let _ = writeln!(
                    self.out,
                    "  {} = call i32 @__slime_tbl_resolve(ptr {}, %slime.Handle {})",
                    db, tptr, hb
                );
                let same = self.next_tmp();
                let _ = writeln!(self.out, "  {} = icmp eq i32 {}, {}", same, da, db);
                let bad = self.next_lbl("alias_bad");
                let ok = self.next_lbl("alias_ok");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", same, bad, ok);
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let tid = self.next_tmp();
                    let slot = self.next_tmp();
                    let _ = writeln!(self.out, "  {tid} = extractvalue %slime.Handle {ha}, 0");
                    let _ = writeln!(self.out, "  {slot} = extractvalue %slime.Handle {ha}, 1");
                    let v0 = self.as_i64_operand(&tid, "i32", false);
                    let v1 = self.as_i64_operand(&slot, "i32", false);
                    self.emit_trap_ops(TrapCode::AliasedPairMut, TrapOperandKind::AliasedPairMut, &v0, &v1, "", "table pair_mut");
                } else {
                    self.emit_trap(TrapCode::AliasedPairMut);
                }
                let _ = writeln!(self.out, "{}:", ok);
                let mut extra_vals = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    let (v, t) = self.eval_operand(ea)?;
                    extra_vals.push(format!("{} {}", llvm_type(self.m, &t), v));
                }
                let va = self.next_tmp();
                let vb = self.next_tmp();
                let ba = self.next_tmp();
                let bb = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    va, row_lty, etid.0, tptr, da
                );
                let _ = writeln!(
                    self.out,
                    "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})",
                    vb, row_lty, etid.0, tptr, db
                );
                let _ = writeln!(self.scratch, "  {} = alloca {}", ba, row_lty);
                let _ = writeln!(self.scratch, "  {} = alloca {}", bb, row_lty);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, va, ba);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, vb, bb);
                let mut call_args = vec![format!("ptr {}", ba), format!("ptr {}", bb)];
                call_args.extend(extra_vals);
                let _ = writeln!(
                    self.out,
                    "  call void @{}({})",
                    cb.name,
                    call_args.join(", ")
                );
                let ua = self.next_tmp();
                let ub = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ua, row_lty, ba);
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ub, row_lty, bb);
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0, tptr, da, row_lty, ua
                );
                let _ = writeln!(
                    self.out,
                    "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})",
                    etid.0, tptr, db, row_lty, ub
                );
            }
            Statement::TableForEachPairMut {
                table,
                callback,
                extra_args,
                ..
            } => {
                let (tptr, Type::Table(etid)) = self.emit_place_ptr(table)? else {
                    return Err(CodegenError::new("TableForEachPairMut expects Table"));
                };
                let cb = &self.m.functions[callback.index()];
                let elem_ty = self.m.table_types[etid.index()].elem_ty.clone();
                let row_lty = llvm_type(self.m, &elem_ty);
                let mut extra_vals = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    let (v, t) = self.eval_operand(ea)?;
                    extra_vals.push(format!("{} {}", llvm_type(self.m, &t), v));
                }
                let len_p = self.next_tmp();
                let len = self.next_tmp();
                let ip = self.next_tmp();
                let jp = self.next_tmp();
                let ba = self.next_tmp();
                let bb = self.next_tmp();
                let _ = writeln!(self.out, "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1", len_p, tptr);
                let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", len, len_p, self.tbaa.hdr_suffix());
                let _ = writeln!(self.scratch, "  {} = alloca i32", ip);
                let _ = writeln!(self.scratch, "  {} = alloca i32", jp);
                let _ = writeln!(self.scratch, "  {} = alloca {}", ba, row_lty);
                let _ = writeln!(self.scratch, "  {} = alloca {}", bb, row_lty);
                let _ = writeln!(self.out, "  store i32 0, ptr {}", ip);

                let lo_h = self.next_lbl("fp_oh");
                let lo_b = self.next_lbl("fp_ob");
                let li_h = self.next_lbl("fp_ih");
                let li_b = self.next_lbl("fp_ib");
                let lo_n = self.next_lbl("fp_on");
                let l_done = self.next_lbl("fp_done");

                let _ = writeln!(self.out, "  br label %{}", lo_h);
                let _ = writeln!(self.out, "{}:", lo_h);
                let iv = self.next_tmp();
                let oc = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", iv, ip);
                let _ = writeln!(self.out, "  {} = icmp ult i32 {}, {}", oc, iv, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", oc, lo_b, l_done);

                let _ = writeln!(self.out, "{}:", lo_b);
                let j0 = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", j0, iv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", j0, jp);
                let _ = writeln!(self.out, "  br label %{}", li_h);

                let _ = writeln!(self.out, "{}:", li_h);
                let jv = self.next_tmp();
                let ic = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load i32, ptr {}", jv, jp);
                let _ = writeln!(self.out, "  {} = icmp ult i32 {}, {}", ic, jv, len);
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", ic, li_b, lo_n);

                let _ = writeln!(self.out, "{}:", li_b);
                let va = self.next_tmp();
                let vb = self.next_tmp();
                let _ = writeln!(self.out, "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})", va, row_lty, etid.0, tptr, iv);
                let _ = writeln!(self.out, "  {} = call {} @__slime_tbl{}_read_at(ptr {}, i32 {})", vb, row_lty, etid.0, tptr, jv);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, va, ba);
                let _ = writeln!(self.out, "  store {} {}, ptr {}", row_lty, vb, bb);
                let mut call_args = Vec::new();
                for (index, row) in [(&iv, &ba), (&jv, &bb)] {
                    if cb.table_callback_handle().is_some() {
                        let id = self.next_tmp();
                        let _ = writeln!(self.out, "  {id} = call %slime.Handle @__slime_tbl_handle_at(ptr {tptr}, i32 {index})");
                        call_args.push(format!("%slime.Handle {id}"));
                    }
                    call_args.push(format!("ptr {row}"));
                }
                call_args.extend(extra_vals);
                let _ = writeln!(self.out, "  call void @{}({})", cb.name, call_args.join(", "));
                let ua = self.next_tmp();
                let ub = self.next_tmp();
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ua, row_lty, ba);
                let _ = writeln!(self.out, "  {} = load {}, ptr {}", ub, row_lty, bb);
                let _ = writeln!(self.out, "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})", etid.0, tptr, iv, row_lty, ua);
                let _ = writeln!(self.out, "  call void @__slime_tbl{}_write_at(ptr {}, i32 {}, {} {})", etid.0, tptr, jv, row_lty, ub);
                let nj = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", nj, jv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", nj, jp);
                let _ = writeln!(self.out, "  br label %{}", li_h);

                let _ = writeln!(self.out, "{}:", lo_n);
                let ni = self.next_tmp();
                let _ = writeln!(self.out, "  {} = add i32 {}, 1", ni, iv);
                let _ = writeln!(self.out, "  store i32 {}, ptr {}", ni, ip);
                let _ = writeln!(self.out, "  br label %{}", lo_h);

                let _ = writeln!(self.out, "{}:", l_done);
            }
            Statement::CapabilityCall { cap, method, args, dst, span, .. } => {
                if self.opts.target == Target::Native {
                    let emits_record = cap == "Db"
                        && (matches!(
                            method.as_str(),
                            "open"
                                | "dbconn_prepare"
                                | "dbconn_begin_tx"
                                | "dbconn_set_busy_deadline"
                                | "dbconn_schema_version"
                                | "dbconn_close"
                                | "dbstmt_query"
                                | "dbstmt_exec"
                                | "dbstmt_finalize"
                                | "dbtx_commit"
                                | "dbtx_rollback"
                        ) || (self.fault_inject && method == "barrier"));
                    let site = emits_record && self.begin_db_site(*span);
                    let emitted = self.emit_native_cap_call(cap, method, args, dst.as_ref())?;
                    if site { self.end_db_site(); }
                    if emitted { return Ok(()); }
                }
                // Unresolved capability call traps cleanly with MissingCapability.
                if self.opts.trap_mode == TrapMode::TrapSite {
                    let detail = format!("capability call `{cap}.{method}` failed");
                    self.emit_trap_ops(
                        TrapCode::MissingCapability,
                        TrapOperandKind::None,
                        "0",
                        "0",
                        &detail,
                        &format!("{cap}.{method}"),
                    );
                } else {
                    self.emit_trap(TrapCode::MissingCapability);
                }
            }
            Statement::Print {
                format,
                value,
                newline,
                ..
            } => {
                let nl = if *newline { "true" } else { "false" };
                match format {
                    slime_mir::PrintFormat::Empty => {
                        let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                    }
                    slime_mir::PrintFormat::Str => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print str operand"))?;
                        let (slice_val, op_ty) = self.eval_operand(op)?;
                        let header = self.next_tmp();
                        let _ = writeln!(self.out, "  {header} = alloca %slime.Slice, align 8");
                        let slice_ty = match &op_ty {
                            Type::Ref { inner, .. } => {
                                let loaded = self.next_tmp();
                                let _ = writeln!(self.out, "  {loaded} = load %slime.Slice, ptr {slice_val}");
                                let _ = writeln!(self.out, "  store %slime.Slice {loaded}, ptr {header}");
                                inner.as_ref()
                            }
                            _ => {
                                let _ = writeln!(self.out, "  store %slime.Slice {slice_val}, ptr {header}");
                                &op_ty
                            }
                        };
                        let data_ptr = self.next_tmp();
                        let _ = writeln!(self.out, "  {data_ptr} = load ptr, ptr {header}");
                        let len_slot = self.next_tmp();
                        let len_ty = if self.opts.target == Target::Wasm32 { "i32" } else { "i64" };
                        let _ = writeln!(self.out, "  {len_slot} = getelementptr %slime.Slice, ptr {header}, i32 0, i32 1");
                        let raw_len = self.next_tmp();
                        let _ = writeln!(self.out, "  {raw_len} = load {len_ty}, ptr {len_slot}");
                        let len64 = if self.opts.target == Target::Wasm32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = zext i32 {raw_len} to i64");
                            w
                        } else {
                            raw_len
                        };
                        let is_byte_str = self.opts.target == Target::Native
                            && match op {
                                Operand::Copy(p) | Operand::Move(p) => {
                                    self.view_shapes.get(p.local.index()).and_then(Option::as_ref).and_then(NarrowShape::as_bits) == Some(8)
                                }
                                _ => false,
                            }
                            && matches!(slice_ty, Type::Slice { elem, .. } if **elem == Type::U32);
                        if is_byte_str {
                            let _ = writeln!(self.out, "  call void @__slime_print_raw(ptr {data_ptr}, i64 {len64})");
                            if *newline {
                                let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                            }
                        } else {
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_print_u32_bytes(ptr {data_ptr}, i64 {len64}, i1 {nl})"
                            );
                        }
                    }
                    slime_mir::PrintFormat::String => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print String operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let tbl_ptr = match op_ty {
                            Type::Ref { .. } => val,
                            Type::Table(_) => {
                                let slot = self.next_tmp();
                                let _ = writeln!(self.out, "  {slot} = alloca %slime.Buffer, align 8");
                                let _ = writeln!(self.out, "  store %slime.Buffer {val}, ptr {slot}");
                                slot
                            }
                            _ => return Err(CodegenError::new("expected String table for print")),
                        };
                        let data_ptr = self.next_tmp();
                        let _ = writeln!(self.out, "  {data_ptr} = load ptr, ptr {tbl_ptr}");
                        let len_slot = self.next_tmp();
                        let _ = writeln!(self.out, "  {len_slot} = getelementptr %slime.Buffer, ptr {tbl_ptr}, i32 0, i32 1");
                        let len32 = self.next_tmp();
                        let _ = writeln!(self.out, "  {len32} = load i32, ptr {len_slot}");
                        let len64 = self.next_tmp();
                        let _ = writeln!(self.out, "  {len64} = zext i32 {len32} to i64");
                        if self.opts.target == Target::Native {
                            let _ = writeln!(self.out, "  call void @__slime_print_raw(ptr {data_ptr}, i64 {len64})");
                            if *newline {
                                let _ = writeln!(self.out, "  call void @__slime_print_nl()");
                            }
                        } else {
                            let _ = writeln!(
                                self.out,
                                "  call void @__slime_print_u32_bytes(ptr {data_ptr}, i64 {len64}, i1 {nl})"
                            );
                        }
                    }
                    slime_mir::PrintFormat::Bool => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print bool operand"))?;
                        let (val, _) = self.eval_operand(op)?;
                        let _ = writeln!(self.out, "  call void @__slime_print_bool(i1 {val}, i1 {nl})");
                    }
                    slime_mir::PrintFormat::Signed => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print signed operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let wide = if op_ty == Type::I32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = sext i32 {val} to i64");
                            w
                        } else {
                            val
                        };
                        let _ = writeln!(self.out, "  call void @__slime_print_i64(i64 {wide}, i1 {nl})");
                    }
                    slime_mir::PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or_else(|| CodegenError::new("missing print unsigned operand"))?;
                        let (val, op_ty) = self.eval_operand(op)?;
                        let wide = if op_ty == Type::U32 {
                            let w = self.next_tmp();
                            let _ = writeln!(self.out, "  {w} = zext i32 {val} to i64");
                            w
                        } else {
                            val
                        };
                        let _ = writeln!(self.out, "  call void @__slime_print_u64(i64 {wide}, i1 {nl})");
                    }
                }
            }
            Statement::Drop { place, .. } => {
                let (ptr, ty) = self.emit_place_ptr(place)?;
                match ty {
                    _ if self.m.type_needs_drop(&ty) => {
                        self.emit_table_drops(&ptr, &ty);
                    }
                    Type::Ref { .. }
                        if place.is_plain_local() && self.alloc_locals[place.local.index()] =>
                    {
                        let p = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = load ptr, ptr {}", p, ptr);
                        if self.m.contains_secrets {
                            self.emit_secret_ref_wipe(place.local.index(), &p);
                        }
                        let _ = writeln!(self.out, "  call void @__slime_free(ptr {})", p);
                        let _ = writeln!(self.out, "  store ptr null, ptr {}", ptr);
                        self.alloc_locals[place.local.index()] = false;
                    }
                    _ => {}
                }
            }
            Statement::Assert { cond, code, .. } => {
                let (c, _) = self.eval_operand(cond)?;
                let bad = self.next_lbl("assert_fail");
                let ok = self.next_lbl("assert_ok");
                let _ = writeln!(self.out, "  br i1 {}, label %{}, label %{}", c, ok, bad);
                let _ = writeln!(self.out, "{}:", bad);
                if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::Panic {
                    let status = self.cur_block
                        .and_then(|bb| self.f.blocks.get(bb as usize))
                        .and_then(|blk| slime_mir::trap::task_status_for_assert(self.m, self.f, blk, self.cur_stmt));
                    if let Some(op) = status {
                        let (value, _) = self.eval_operand(&op)?;
                        let child = self.as_i64_operand(&value, "i32", false);
                        self.emit_trap_ops(*code, TrapOperandKind::TaskFailure, &child, "0", "", "");
                    } else {
                        self.emit_trap(*code);
                    }
                } else if self.opts.trap_mode == TrapMode::TrapSite && *code == TrapCode::InvalidRefinement {
                    let refined = self
                        .cur_block
                        .and_then(|bb| self.f.blocks.iter().find(|b| b.id.0 == bb))
                        .and_then(|blk| refinement_operand_for_assert(self.f, blk, self.cur_stmt, cond));
                    if let Some((op, ty)) = refined {
                        let (rv, _) = self.eval_operand(&op)?;
                        let (kind, lty, signed) = match ty {
                            Type::I32 => (TrapOperandKind::RefinementI64, "i32", true),
                            Type::I64 => (TrapOperandKind::RefinementI64, "i64", true),
                            Type::U32 => (TrapOperandKind::RefinementU64, "i32", false),
                            Type::U64 => (TrapOperandKind::RefinementU64, "i64", false),
                            Type::F32 => (TrapOperandKind::RefinementF32, "float", false),
                            Type::F64 => (TrapOperandKind::RefinementF64, "double", false),
                            _ => (TrapOperandKind::None, "i64", false),
                        };
                        if kind != TrapOperandKind::None {
                            let v0 = self.as_i64_operand(&rv, lty, signed);
                            let detail = self
                                .m
                                .assertion_messages
                                .get(&self.cur_span)
                                .cloned()
                                .unwrap_or_default();
                            self.emit_trap_ops(*code, kind, &v0, "0", &detail, "");
                        } else {
                            self.emit_trap(*code);
                        }
                    } else {
                        self.emit_trap(*code);
                    }
                } else {
                    self.emit_trap(*code);
                }
                let _ = writeln!(self.out, "{}:", ok);
            }
            Statement::StorageDead { local, .. } if self.f.secret_locals.contains(local) => {
                let ty = self.f.locals[local.index()].ty.clone();
                if !matches!(ty, Type::Ref { .. }) {
                    let shape = self.view_shapes[local.index()].clone();
                    if shaped_storage_type(self.m, &ty, shape.as_ref()) != "{}" {
                        self.emit_zero_type_volatile(&format!("%l{}", local.0), &ty, shape.as_ref());
                    }
                }
            }
            Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
        }
        Ok(())
    }

    pub(crate) fn emit_table_bounds_check(&mut self, tptr: &str, idx: &str) {
        let len_p = self.next_tmp();
        let len = self.next_tmp();
        let oob = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {} = getelementptr %slime.Table, ptr {}, i32 0, i32 1",
            len_p, tptr
        );
        let _ = writeln!(self.out, "  {} = load i32, ptr {}{}", len, len_p, self.tbaa.hdr_suffix());
        let _ = writeln!(self.out, "  {} = icmp uge i32 {}, {}", oob, idx, len);
        let bad = self.next_lbl("tbl_oob");
        let ok = self.next_lbl("tbl_ok");
        let _ = writeln!(
            self.out,
            "  br i1 {}, label %{}, label %{}{}",
            oob, bad, ok, self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{}:", bad);
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(idx, "i32", false);
            let v1 = self.as_i64_operand(&len, "i32", false);
            self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::OutOfBounds);
        }
        let _ = writeln!(self.out, "{}:", ok);
    }

    pub(crate) fn emit_columns_bounds_check(&mut self, cptr: &str, idx: &str) {
        let len_p = self.next_tmp();
        let len = self.next_tmp();
        let oob = self.next_tmp();
        let _ = writeln!(self.out, "  {len_p} = getelementptr %slime.Columns, ptr {cptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {len} = load i32, ptr {len_p}{}", self.tbaa.hdr_suffix());
        let _ = writeln!(self.out, "  {oob} = icmp uge i32 {idx}, {len}");
        let bad = self.next_lbl("col_oob");
        let ok = self.next_lbl("col_ok");
        let _ = writeln!(
            self.out,
            "  br i1 {oob}, label %{bad}, label %{ok}{}",
            self.tbaa.cold_trap_true()
        );
        let _ = writeln!(self.out, "{bad}:");
        if self.opts.trap_mode == TrapMode::TrapSite {
            let v0 = self.as_i64_operand(idx, "i32", false);
            let v1 = self.as_i64_operand(&len, "i32", false);
            self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &v0, &v1, "", "");
        } else {
            self.emit_trap(TrapCode::OutOfBounds);
        }
        let _ = writeln!(self.out, "{ok}:");
    }
}
