use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_place_ptr(&mut self, place: &Place) -> Result<(String, Type), CodegenError> {
        self.place_address(place, view::Access::Read)
    }

    pub(crate) fn place_address(&mut self, place: &Place, access: view::Access) -> Result<(String, Type), CodegenError> {
        let (ptr, ty, _) = self.resolve_place_shaped(place, access, &mut None)?;
        Ok((ptr, ty))
    }

    pub(crate) fn resolve_place_shaped(&mut self, place: &Place, access: view::Access, path: &mut Option<view::ArrayPath>) -> Result<(String, Type, Option<NarrowShape>), CodegenError> {
        let mut pending = None;
        let mut ptr = format!("%l{}", place.local.0);
        let mut ty = self.f.locals[place.local.index()].ty.clone();
        let mut shape = self.view_shapes[place.local.index()].clone();
        let mut downcast: Option<u32> = None;

        for (step, proj) in place.projections.iter().enumerate() {
            match proj {
                Projection::Deref => {
                    let Type::Ref { inner, .. } = ty else {
                        return Err(CodegenError::new("deref of non-ref"));
                    };
                    let loaded = self.next_tmp();
                    let _ = writeln!(self.out, "  {} = load ptr, ptr {}", loaded, ptr);
                    ptr = loaded;
                    ty = *inner;
                    downcast = None;
                }
                Projection::Field(idx) => {
                    if let Some(projection) = path { projection.steps.push(idx.to_string()); }
                    let i = *idx as usize;
                    match ty {
                        Type::Struct(sid) => {
                            let s = &self.m.structs[sid.index()];
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr %struct.S{}, ptr {}, i32 0, i32 {}",
                                next_ptr, sid.0, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = s.fields[i].ty.clone();
                            shape = field_narrow_shape(self.m, sid, i, self.opts.target);
                        }
                        Type::Tuple(ref elems) => {
                            let qty = shaped_storage_type(self.m, &ty, shape.as_ref());
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 {}",
                                next_ptr, qty, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = elems[i].clone();
                            shape = shape.and_then(|s| s.field_shape(i));
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                            let qty = llvm_type(self.m, &ty);
                            let next_ptr = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr {}, ptr {}, i32 0, i32 {}",
                                next_ptr, qty, ptr, idx
                            );
                            ptr = next_ptr;
                            ty = Type::F32;
                            shape = None;
                        }
                        Type::Enum(eid) => {
                            let variant = downcast.ok_or_else(|| {
                                CodegenError::new("enum field projection missing downcast")
                            })?;
                            let e = &self.m.enums[eid.index()];
                            let v = &e.variants[variant as usize];
                            if is_zst(self.m, &v.payload[i], self.opts.target) {
                                ty = v.payload[i].clone();
                                shape = None;
                                downcast = None;
                            } else {
                                let mut off = 0u32;
                                for p_ty in v.payload.iter().take(i) {
                                    let (sz, al) = llvm_type_size_align(self.m, p_ty, self.opts.target);
                                    off = align_up(off, al);
                                    off += sz;
                                }
                                let (_, al) = llvm_type_size_align(self.m, &v.payload[i], self.opts.target);
                                off = align_up(off, al);
                                let pay_base = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 1",
                                    pay_base, eid.0, ptr
                                );
                                let fptr = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = getelementptr i8, ptr {}, i32 {}",
                                    fptr, pay_base, off
                                );
                                ptr = fptr;
                                ty = v.payload[i].clone();
                                shape = None;
                                downcast = None;
                            }
                        }
                        other => {
                            return Err(CodegenError::new(format!(
                                "invalid field projection on {:?}",
                                other
                            )))
                        }
                    }
                }
                Projection::Index(idx_local) => {
                    let idx_ty = &self.f.locals[idx_local.index()].ty;
                    let idx_val = self.load_local(*idx_local);
                    let idx_i64 = if *idx_ty == Type::I64 || *idx_ty == Type::U64 {
                        idx_val
                    } else if idx_ty.is_signed_int() {
                        let t = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = sext i32 {} to i64", t, idx_val);
                        t
                    } else {
                        let t = self.next_tmp();
                        let _ = writeln!(self.out, "  {} = zext i32 {} to i64", t, idx_val);
                        t
                    };
                    if let Some(projection) = path { projection.steps.push(idx_i64.clone()); }
                    match ty {
                        Type::Array(ref elem, len) => {
                            let oob = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = icmp uge i64 {}, {}",
                                oob, idx_i64, len
                            );
                            let bad = self.next_lbl("oob");
                            let ok = self.next_lbl("idx_ok");
                            let _ = writeln!(
                                self.out,
                                "  br i1 {}, label %{}, label %{}{}",
                                oob, bad, ok, self.tbaa.cold_trap_true()
                            );
                            let _ = writeln!(self.out, "{}:", bad);
                            if self.opts.trap_mode == TrapMode::TrapSite {
                                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len.to_string(), "", "");
                            } else {
                                self.emit_trap(TrapCode::OutOfBounds);
                            }
                            let _ = writeln!(self.out, "{}:", ok);
                            let qty = shaped_storage_type(self.m, &ty, shape.as_ref());
                            let np = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr inbounds {}, ptr {}, i64 0, i64 {}",
                                np, qty, ptr, idx_i64
                            );
                            ptr = np;
                            shape = shape.and_then(|s| s.elem_shape(elem));
                            ty = (**elem).clone();
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                            let len = match ty {
                                Type::Vec2 => 2,
                                Type::Vec3 => 3,
                                Type::Vec4 => 4,
                                Type::Mat4 => 16,
                                _ => unreachable!(),
                            };
                            let oob = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = icmp uge i64 {}, {}",
                                oob, idx_i64, len
                            );
                            let bad = self.next_lbl("oob");
                            let ok = self.next_lbl("idx_ok");
                            let _ = writeln!(
                                self.out,
                                "  br i1 {}, label %{}, label %{}{}",
                                oob, bad, ok, self.tbaa.cold_trap_true()
                            );
                            let _ = writeln!(self.out, "{}:", bad);
                            if self.opts.trap_mode == TrapMode::TrapSite {
                                self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len.to_string(), "", "");
                            } else {
                                self.emit_trap(TrapCode::OutOfBounds);
                            }
                            let _ = writeln!(self.out, "{}:", ok);
                            let qty = llvm_type(self.m, &ty);
                            let np = self.next_tmp();
                            let _ = writeln!(
                                self.out,
                                "  {} = getelementptr inbounds {}, ptr {}, i64 0, i64 {}",
                                np, qty, ptr, idx_i64
                            );
                            ptr = np;
                            ty = Type::F32;
                            shape = None;
                        }
                        Type::Slice { ref elem, .. } => {
                            let cache_key = (step == 0
                                || (step == 1 && matches!(place.projections[0], Projection::Deref)))
                            .then_some(place.local);
                            let elem_shape = shape.as_ref().and_then(|s| s.elem_shape(elem));
                            let (data_p, len_i64, _) = self.emit_validate_slice(&ptr, elem, elem_shape.as_ref(), cache_key);
                            let skip_oob = self.in_fast_loop
                                && self.cur_block.is_some_and(|bb| self.fast_loop_sites.contains(&(bb, self.cur_stmt)))
                                && cache_key.is_some_and(|lid| self.fast_loop_slices.contains_key(&lid));
                            if !skip_oob {
                                let oob = self.next_tmp();
                                let _ = writeln!(
                                    self.out,
                                    "  {} = icmp uge i64 {}, {}",
                                    oob, idx_i64, len_i64
                                );
                                let bad = self.next_lbl("slice_oob");
                                let ok = self.next_lbl("slice_ok");
                                let _ = writeln!(
                                    self.out,
                                    "  br i1 {}, label %{}, label %{}{}",
                                    oob, bad, ok, self.tbaa.cold_trap_true()
                                );
                                let _ = writeln!(self.out, "{}:", bad);
                                if self.opts.trap_mode == TrapMode::TrapSite {
                                    self.emit_trap_ops(TrapCode::OutOfBounds, TrapOperandKind::Bounds, &idx_i64, &len_i64, "", "");
                                } else {
                                    self.emit_trap(TrapCode::OutOfBounds);
                                }
                                let _ = writeln!(self.out, "{}:", ok);
                                // `idx < len` guarantees `len != 0`, so the dominating
                                // slice header validation guarantees `!pbad` here.
                                if let Some(local) = cache_key {
                                    let dom_bb = if self.in_fast_loop {
                                        self.fast_loop_preheader
                                    } else {
                                        self.cur_block
                                    };
                                    if let Some(p_ok) = dom_bb.and_then(|bb| self.slice_dom.lookup_p_ok(local, bb)) {
                                        let _ = writeln!(self.out, "  call void @llvm.assume(i1 {p_ok})");
                                    }
                                }
                            }
                            let adapted = self.m.adapted_slice_elements.contains(elem);
                            let address = self.index_address(elem, elem_shape.as_ref(),
                                adapted.then_some(ptr.as_str()), &data_p, &idx_i64);
                            if adapted {
                                if access == view::Access::Array && self.projects_final_view(place, step)? {
                                    *path = Some(view::ArrayPath {
                                        header: ptr, address: address.clone(), steps: Vec::new(),
                                    });
                                    ptr = address;
                                    shape = elem_shape;
                                } else {
                                    let mode = if access == view::Access::Array { view::Access::Read } else { access };
                                    (ptr, pending) = self.view_element(&ptr, &address, elem, mode, step + 1 == place.projections.len());
                                    shape = None;
                                }
                            } else {
                                ptr = address;
                                if self.needs_foreign_validation(elem) {
                                    self.validate_foreign_value(&ptr, elem);
                                }
                                shape = elem_shape;
                            }
                            ty = (**elem).clone();
                        }
                        other => {
                            return Err(CodegenError::new(format!(
                                "invalid index projection on {:?}",
                                other
                            )))
                        }
                    }
                }
                Projection::Downcast(variant) => {
                    let Type::Enum(eid) = ty else {
                        return Err(CodegenError::new("Downcast expects Enum"));
                    };
                    let tp = self.next_tmp();
                    let tv = self.next_tmp();
                    let mismatch = self.next_tmp();
                    let bad = self.next_lbl("downcast_bad");
                    let ok = self.next_lbl("downcast_ok");
                    let _ = writeln!(
                        self.out,
                        "  {} = getelementptr %enum.E{}, ptr {}, i32 0, i32 0",
                        tp, eid.0, ptr
                    );
                    let _ = writeln!(self.out, "  {} = load i32, ptr {}", tv, tp);
                    let _ = writeln!(
                        self.out,
                        "  {} = icmp ne i32 {}, {}",
                        mismatch, tv, variant
                    );
                    let _ = writeln!(
                        self.out,
                        "  br i1 {}, label %{}, label %{}{}",
                        mismatch, bad, ok, self.tbaa.cold_trap_true()
                    );
                    let _ = writeln!(self.out, "{}:", bad);
                    if self.opts.trap_mode == TrapMode::TrapSite {
                        let v0 = self.as_i64_operand(&tv, "i32", false);
                        self.emit_trap_ops(TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTag, &v0, &variant.to_string(), "", "");
                    } else {
                        self.emit_trap(TrapCode::InvalidEnumTag);
                    }
                    let _ = writeln!(self.out, "{}:", ok);
                    downcast = Some(*variant);
                    shape = None;
                }
            }
        }
        if let Some(write) = pending {
            self.defer_write(write, access, &ptr, &ty);
        }
        Ok((ptr, ty, shape))
    }

    pub(crate) fn place_narrow_shape(&self, place: &Place) -> Option<NarrowShape> {
        if self.opts.target != Target::Native {
            return None;
        }
        // Elements loaded through an adapted foreign view live in wide scratch storage.
        let mut ty = self.f.locals[place.local.index()].ty.clone();
        let mut downcast: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    let Type::Ref { inner, .. } = ty else { return None };
                    ty = *inner;
                    downcast = None;
                }
                Projection::Field(idx) => {
                    let i = *idx as usize;
                    ty = match ty {
                        Type::Struct(sid) => self.m.structs.get(sid.index())?.fields.get(i)?.ty.clone(),
                        Type::Tuple(elems) => elems.get(i)?.clone(),
                        Type::Enum(eid) => self
                            .m
                            .enums
                            .get(eid.index())?
                            .variants
                            .get(downcast? as usize)?
                            .payload
                            .get(i)?
                            .clone(),
                        _ => return None,
                    };
                    downcast = None;
                }
                Projection::Index(_) => match ty {
                    Type::Slice { elem, .. } => {
                        if self.m.adapted_slice_elements.contains(&elem) {
                            return None;
                        }
                        ty = *elem;
                    }
                    Type::Array(elem, _) => ty = *elem,
                    _ => return None,
                },
                Projection::Downcast(v) => downcast = Some(*v),
            }
        }
        self.f.project_narrow_shape(self.m, place, self.view_shapes[place.local.index()].clone())
    }

    // A foreign view may contain malformed Boolean bytes. Validate only the
    // element actually projected, before a copy or borrow can carry invalid
    // bits into an LLVM i1. Nested records are checked at the same boundary.
    pub(crate) fn needs_foreign_validation(&self, ty: &Type) -> bool {
        match ty {
            Type::Bool => true,
            Type::Struct(id) => self.m.structs[id.index()]
                .fields.iter().any(|f| self.needs_foreign_validation(&f.ty)),
            Type::Tuple(fields) => fields.iter().any(|f| self.needs_foreign_validation(f)),
            Type::Array(elem, _) => self.needs_foreign_validation(elem),
            Type::Enum(_) => true,
            _ => false,
        }
    }

    pub(crate) fn validate_foreign_value(&mut self, ptr: &str, ty: &Type) {
        match ty {
            Type::Bool => {
                let raw = self.next_tmp();
                let invalid = self.next_tmp();
                let bad = self.next_lbl("bool_slice_invalid");
                let good = self.next_lbl("bool_slice_valid");
                let _ = writeln!(self.out, "  {raw} = load i8, ptr {ptr}");
                let _ = writeln!(self.out, "  {invalid} = icmp ugt i8 {raw}, 1");
                let _ = writeln!(self.out, "  br i1 {invalid}, label %{bad}, label %{good}{}", self.tbaa.cold_trap_true());
                let _ = writeln!(self.out, "{bad}:");
                self.emit_trap(TrapCode::InvalidEnumTag);
                let _ = writeln!(self.out, "{good}:");
            }
            Type::Struct(id) => {
                let fields: Vec<Type> = self.m.structs[id.index()]
                    .fields.iter().map(|f| f.ty.clone()).collect();
                for (i, field) in fields.iter().enumerate() {
                    if !self.needs_foreign_validation(field) {
                        continue;
                    }
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr %struct.S{}, ptr {ptr}, i32 0, i32 {i}", id.0);
                    self.validate_foreign_value(&field_ptr, field);
                }
            }
            Type::Tuple(fields) => {
                for (i, field) in fields.iter().enumerate() {
                    if !self.needs_foreign_validation(field) {
                        continue;
                    }
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr {}, ptr {ptr}, i32 0, i32 {i}",
                        llvm_type(self.m, ty));
                    self.validate_foreign_value(&field_ptr, field);
                }
            }
            Type::Array(elem, len) => {
                let array_ty = llvm_type(self.m, ty);
                if *len <= 8 {
                    for i in 0..*len {
                        let field_ptr = self.next_tmp();
                        let _ = writeln!(self.out,
                            "  {field_ptr} = getelementptr {array_ty}, ptr {ptr}, i32 0, i32 {i}");
                        self.validate_foreign_value(&field_ptr, elem);
                    }
                } else {
                    let counter = self.next_tmp();
                    let loop_label = self.next_lbl("foreign_array_check");
                    let body_label = self.next_lbl("foreign_array_item");
                    let done_label = self.next_lbl("foreign_array_done");
                    let _ = writeln!(self.scratch, "  {counter} = alloca i64");
                    let _ = writeln!(self.out, "  store i64 0, ptr {counter}");
                    let _ = writeln!(self.out, "  br label %{loop_label}");
                    let _ = writeln!(self.out, "{loop_label}:");
                    let index = self.next_tmp();
                    let done = self.next_tmp();
                    let _ = writeln!(self.out, "  {index} = load i64, ptr {counter}");
                    let _ = writeln!(self.out, "  {done} = icmp uge i64 {index}, {len}");
                    let _ = writeln!(self.out,
                        "  br i1 {done}, label %{done_label}, label %{body_label}");
                    let _ = writeln!(self.out, "{body_label}:");
                    let field_ptr = self.next_tmp();
                    let _ = writeln!(self.out,
                        "  {field_ptr} = getelementptr {array_ty}, ptr {ptr}, i64 0, i64 {index}");
                    self.validate_foreign_value(&field_ptr, elem);
                    let next = self.next_tmp();
                    let _ = writeln!(self.out, "  {next} = add nuw i64 {index}, 1");
                    let _ = writeln!(self.out, "  store i64 {next}, ptr {counter}");
                    let _ = writeln!(self.out, "  br label %{loop_label}");
                    let _ = writeln!(self.out, "{done_label}:");
                }
            }
            Type::Enum(id) => {
                let variants: Vec<Vec<Type>> = self.m.enums[id.index()]
                    .variants.iter().map(|v| v.payload.clone()).collect();
                let tag_ptr = self.next_tmp();
                let tag = self.next_tmp();
                let done = self.next_lbl("foreign_enum_valid");
                let _ = writeln!(self.out,
                    "  {tag_ptr} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 0", id.0);
                let _ = writeln!(self.out, "  {tag} = load i32, ptr {tag_ptr}");
                for (variant, payload) in variants.iter().enumerate() {
                    let same = self.next_tmp();
                    let hit = self.next_lbl("foreign_enum_case");
                    let miss = self.next_lbl("foreign_enum_next");
                    let _ = writeln!(self.out, "  {same} = icmp eq i32 {tag}, {variant}");
                    let _ = writeln!(self.out,
                        "  br i1 {same}, label %{hit}, label %{miss}");
                    let _ = writeln!(self.out, "{hit}:");
                    if !payload.is_empty() {
                        let base = self.next_tmp();
                        let _ = writeln!(self.out,
                            "  {base} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", id.0);
                        let mut offset = 0u32;
                        for field in payload {
                            let (size, align) = llvm_type_size_align(self.m, field, self.opts.target);
                            offset = align_up(offset, align);
                            if self.needs_foreign_validation(field) {
                                let field_ptr = self.next_tmp();
                                let _ = writeln!(self.out,
                                    "  {field_ptr} = getelementptr i8, ptr {base}, i32 {offset}");
                                self.validate_foreign_value(&field_ptr, field);
                            }
                            offset += size;
                        }
                    }
                    let _ = writeln!(self.out, "  br label %{done}");
                    let _ = writeln!(self.out, "{miss}:");
                }
                self.emit_trap(TrapCode::InvalidEnumTag);
                let _ = writeln!(self.out, "{done}:");
            }
            _ => {}
        }
    }

    // MIR arithmetic and by-value calls use i32 carriers. Convert at the
    // storage boundary so array views and C slices agree on element stride.
    pub(crate) fn convert_storage_shape(&mut self, val: &str, ty: &Type, shape: &NarrowShape, load: bool) -> String {
        let mut tmp = self.tmp;
        let mut next = || {
            let id = tmp;
            tmp += 1;
            format!("%t{id}")
        };
        let out = buffer::emit_convert(&mut self.out, &mut next, self.m, val, ty, shape, load);
        self.tmp = tmp;
        out
    }

    pub(crate) fn load_local(&mut self, l: LocalId) -> String {
        let ty = &self.f.locals[l.index()].ty;
        if is_zst(self.m, ty, self.opts.target) {
            return "zeroinitializer".into();
        }
        let shape = self.view_shapes[l.index()].as_ref();
        let lty = shaped_storage_type(self.m, ty, shape);
        let (_, al) = shaped_storage_layout(self.m, ty, self.opts.target, shape);
        let t = self.next_tmp();
        let _ = writeln!(self.out, "  {} = load {}, ptr %l{}, align {}", t, lty, l.0, al.max(1));
        t
    }

    pub(crate) fn eval_operand(&mut self, op: &Operand) -> Result<(String, Type), CodegenError> {
        match op {
            Operand::Const(c) => Ok((llvm_const(c), c.ty())),
            Operand::FuncRef(fid) => {
                let target = &self.m.functions[fid.index()];
                let params: Vec<Type> = target.param_locals().iter().map(|l| l.ty.clone()).collect();
                let sig_id = self
                    .m
                    .func_sigs
                    .iter()
                    .position(|s| s.params == params && s.ret == target.ret_ty)
                    .map(|i| slime_mir::FuncSigId(i as u32))
                    .unwrap_or(slime_mir::FuncSigId(0));
                Ok((format!("@{}", target.name), Type::Func(sig_id)))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (ptr, ty, place_shape) = self.resolve_place_shaped(p, view::Access::Read, &mut None)?;
                let val = self.load_resolved(p, &ptr, &ty, place_shape, matches!(op, Operand::Move(_)));
                if p.is_plain_local() && self.canonical_float_locals.contains(&p.local) {
                    self.canonical_float_regs.insert(val.clone());
                }
                Ok((val, ty))
            }
        }
    }

    /// Load through an already checked address. Swap must resolve each
    /// projection once and snapshot both values before either store.
    pub(crate) fn load_resolved(
        &mut self,
        p: &Place,
        ptr: &str,
        ty: &Type,
        place_shape: Option<NarrowShape>,
        moving: bool,
    ) -> String {
        if is_zst(self.m, ty, self.opts.target) {
            return "zeroinitializer".into();
        }
        let shape = place_shape
            .filter(|_| ty.is_int_or_int_array() || matches!(ty, Type::Array(..) | Type::Tuple(_)));
        let lty = shaped_storage_type(self.m, ty, shape.as_ref());
        let (_, al) = shaped_storage_layout(self.m, ty, self.opts.target, shape.as_ref());
        let alias_suffix = self.tbaa.alias_suffix_for_place(p);
        let t = self.next_tmp();
        let _ = writeln!(self.out, "  {t} = load {lty}, ptr {ptr}, align {}{alias_suffix}", al.max(1));
        let val = match shape {
            Some(ref s) => self.convert_storage_shape(&t, ty, s, true),
            None => t,
        };
        if moving && self.m.type_needs_drop(ty) {
            let _ = writeln!(self.out, "  store {lty} zeroinitializer, ptr {ptr}, align {}{alias_suffix}", al.max(1));
        }
        val
    }

    pub(crate) fn store_place(&mut self, place: &Place, ptr: &str, ty: &Type, val: &str) {
        let alias_suffix = self.tbaa.alias_suffix_for_place(place);
        if let Some(shape) = self
            .place_narrow_shape(place)
            .filter(|_| ty.is_int_or_int_array() || matches!(ty, Type::Array(..) | Type::Tuple(_)))
        {
            let v = self.convert_storage_shape(val, ty, &shape, false);
            let lty = shaped_storage_type(self.m, ty, Some(&shape));
            let (_, al) = shaped_storage_layout(self.m, ty, self.opts.target, Some(&shape));
            let _ = writeln!(self.out, "  store {lty} {v}, ptr {ptr}, align {}{alias_suffix}", al.max(1));
        } else {
            let escaped_float = self.tbaa.defer_canon_nan()
                && matches!(ty, Type::F32 | Type::F64)
                && place.projections.iter().any(|pr| {
                    matches!(pr, Projection::Deref | Projection::Index(_))
                })
                && !self.is_canonical_float_value(val, ty);
            if escaped_float {
                let is_f32 = *ty == Type::F32;
                let lty = if is_f32 { "float" } else { "double" };
                let canon = if self.fn_uses_fsqrt() {
                    self.emit_canon_nan_bits(lty, is_f32, val)
                } else {
                    self.emit_canon_nan_arith(lty, is_f32, val)
                };
                self.store_value_with_alias(ptr, ty, &canon, &alias_suffix);
            } else {
                self.store_value_with_alias(ptr, ty, val, &alias_suffix);
            }
        }
    }

    pub(crate) fn store_value(&mut self, ptr: &str, ty: &Type, val: &str) {
        self.store_value_with_alias(ptr, ty, val, "");
    }

    fn store_value_with_alias(&mut self, ptr: &str, ty: &Type, val: &str, alias_suffix: &str) {
        if is_zst(self.m, ty, self.opts.target) {
            return;
        }
        let lty = llvm_type(self.m, ty);
        let (_, al) = llvm_type_size_align(self.m, ty, self.opts.target);
        let _ = writeln!(self.out, "  store {} {}, ptr {}, align {}{alias_suffix}", lty, val, ptr, al.max(1));
    }
}
