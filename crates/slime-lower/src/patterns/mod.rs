use super::*;
pub(crate) mod match_lower;
pub(crate) mod control;
pub(crate) mod collect;

impl BodyCtx {
    /// Continue in a fresh block only when the condition holds.
    fn require(&mut self, cond: Operand, fail: BlockId, span: MirSpan) {
        let pass = self.func.add_block();
        self.func
            .block_mut(self.cur_block)
            .set_term(Terminator::Branch {
                cond,
                then_block: pass,
                else_block: fail,
                span,
            });
        self.cur_block = pass;
    }

    pub(super) fn compare(&mut self, lhs: Operand, op: BinOp, rhs: Operand, fail: BlockId, span: MirSpan) {
        let test = self.value(Type::Bool, Rvalue::BinaryOp { op, lhs, rhs }, span);
        self.require(test, fail, span);
    }
}

impl MirLowerCtx<'_> {
    pub(super) fn pattern_error(&mut self, pat: &HirPattern, reason: &str) {
        self.diagnostics.push(
            Diagnostic::error(reason)
                .with_code("E0320")
                .with_primary(pat.span, "cannot lower this pattern"),
        );
    }

    pub(super) fn require_pattern(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        fail: BlockId,
    ) {
        use HirPatternKind as P;
        let span = Self::mir_span(pat.span);
        if matches!(
            pat.kind,
            P::Wildcard | P::Binding { subpattern: None, .. }
        ) {
            return;
        }
        let (place, ty) = if let Type::Ref { mutable, inner } = ty {
            let base = if place.projections.is_empty() {
                place
            } else {
                let tmp = bc.new_temp(ty.clone(), span);
                let rvalue = if *mutable {
                    Rvalue::Borrow {
                        mutable: true,
                        place: place.deref(),
                    }
                } else {
                    Rvalue::Use(Operand::Copy(place))
                };
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue,
                    span,
                });
                Place::local(tmp)
            };
            (base.deref(), inner.as_ref())
        } else {
            (place, ty)
        };
        match &pat.kind {
            P::Wildcard
            | P::Binding {
                subpattern: None, ..
            } => {}
            P::Error => self.pattern_error(pat, "invalid pattern"),
            P::Binding {
                subpattern: Some(inner),
                ..
            } => self.require_pattern(bc, place, ty, inner, fail),
            P::Or(alts) => {
                let pass = bc.func.add_block();
                let mut names = Vec::new();
                collect_pattern_locals(pat, &mut names);
                let selector = (!names.is_empty()).then(|| bc.new_temp(Type::U32, span));
                if let Some(id) = selector {
                    bc.selectors.insert(pat.id, id);
                }
                for (i, alt) in alts.iter().enumerate() {
                    let next = if i + 1 == alts.len() {
                        fail
                    } else {
                        bc.func.add_block()
                    };
                    self.require_pattern(bc, place.clone(), ty, alt, next);
                    if let Some(id) = selector {
                        bc.emit(Statement::Assign {
                            place: Place::local(id),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i as u32))),
                            span,
                        });
                    }
                    bc.func
                        .block_mut(bc.cur_block)
                        .set_term(Terminator::Goto(pass));
                    bc.cur_block = next;
                }
                bc.cur_block = pass;
            }
            P::Range {
                start,
                end,
                inclusive,
            } => {
                let upper = if *inclusive { BinOp::Le } else { BinOp::Lt };
                for (bound, op) in [(start, BinOp::Ge), (end, upper)] {
                    if let Some(bound) = bound {
                        let rhs = self.pattern_bound(bc, bound);
                        bc.compare(Operand::Copy(place.clone()), op, rhs, fail, span);
                    }
                }
            }
            P::Literal { lit: Literal::String(value) | Literal::RawString { value, .. }, .. } => {
                let id = bc.new_temp(text_type(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(id),
                    rvalue: Rvalue::StaticBytes(value.as_bytes().to_vec()),
                    span,
                });
                self.require_equal(bc, [place, Place::local(id)], ty, Some(&Ty::Str), fail, span);
            }
            P::Literal { lit, negated } => {
                let value = self.lower_literal(lit, pat.id, pat.span, *negated);
                bc.compare(
                    Operand::Copy(place),
                    BinOp::Eq,
                    Operand::Const(value),
                    fail,
                    span,
                );
            }
            P::Path(Resolution::Def(did), _) if self.hir.consts.contains_key(did) => {
                let rhs = self.lower_constant(bc, *did);
                bc.compare(Operand::Copy(place), BinOp::Eq, rhs, fail, span);
            }
            P::Slice(items) => {
                let (Type::Array(elem, _) | Type::Slice { elem, .. }) = ty else {
                    return self.pattern_error(pat, "expected array or slice");
                };
                let len = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
                bc.compare(
                    len,
                    BinOp::Eq,
                    Operand::Const(ConstValue::U32(items.len() as u32)),
                    fail,
                    span,
                );
                for (i, item) in items.iter().enumerate() {
                    let index = bc.literal_index(i, span);
                    self.require_pattern(bc, place.clone().index(index), elem, item, fail);
                }
            }
            P::Tuple(items) => {
                let Type::Tuple(types) = ty else {
                    return self.pattern_error(pat, "expected tuple");
                };
                for (i, (item, t)) in items.iter().zip(types).enumerate() {
                    self.require_pattern(bc, place.clone().field(i as u32), t, item, fail);
                }
            }
            P::Struct { fields, .. } if matches!(ty, Type::Struct(_)) => {
                let Type::Struct(sid) = ty else {
                    unreachable!()
                };
                for field in fields {
                    let Some(&i) = self.struct_fields[sid].get(&field.name) else {
                        return self.pattern_error(pat, "unknown field");
                    };
                    if let Some(inner) = &field.pattern {
                        let t = self.module.structs[sid.index()].fields[i].ty.clone();
                        self.require_pattern(bc, place.clone().field(i as u32), &t, inner, fail);
                    }
                }
            }
            P::TupleStruct { .. } | P::Path(..) | P::Struct { .. } | P::EnumShorthand { .. } => {
                if *ty == Type::U32 {
                    let namespace = self.check.expr_types.get(&pat.id);
                    // FmtError has a single unit constructor.
                    if matches!(namespace, Some(Ty::FmtError)) {
                        return;
                    }
                    let variant = match &pat.kind {
                        P::Path(_, segments) => segments.last(),
                        P::EnumShorthand { name, .. } => Some(name),
                        _ => None,
                    };
                    let code = namespace.zip(variant).and_then(|(ty, name)| ty.error_code(name));
                    let Some(code) = code else {
                        return self.pattern_error(pat, "unresolved error variant");
                    };
                    bc.compare(
                        Operand::Copy(place),
                        BinOp::Eq,
                        Operand::Const(ConstValue::U32(code)),
                        fail,
                        span,
                    );
                    return;
                }
                let Type::Enum(eid) = ty else {
                    return self.pattern_error(pat, "expected enum");
                };
                let variants = &self.module.enums[eid.index()].variants;
                let index = match &pat.kind {
                    P::EnumShorthand { name, .. } => variants.iter().position(|v| &v.name == name),
                    P::TupleStruct { res, segments: path, .. } | P::Struct { res, segments: path, .. } | P::Path(res, path) => {
                        match res {
                            Resolution::Variant(_, i) => Some(*i),
                            Resolution::Builtin(BuiltinSym::None | BuiltinSym::Ok) => Some(0),
                            Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Err) => Some(1),
                            Resolution::Builtin(
                                BuiltinSym::RecvState
                                | BuiltinSym::SendOwnedResult
                                | BuiltinSym::RecvWaitResult
                                | BuiltinSym::SendWaitResult
                                | BuiltinSym::WaitEvent,
                            ) => path
                                .get(1)
                                .and_then(|name| variants.iter().position(|v| &v.name == name)),
                            _ => None,
                        }
                    }
                    _ => unreachable!(),
                };
                let Some(i) = index.filter(|i| *i < variants.len()) else {
                    return self.pattern_error(pat, "unresolved variant");
                };
                let types = variants[i].payload.clone();
                let tag = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                bc.compare(
                    tag,
                    BinOp::Eq,
                    Operand::Const(ConstValue::U32(i as u32)),
                    fail,
                    span,
                );
                // A downcast is valid only along the successful tag edge.
                let payload = place.downcast(i as u32);
                match &pat.kind {
                    P::TupleStruct { fields, .. }
                    | P::EnumShorthand {
                        payload: HirEnumPatPayload::Tuple(fields),
                        ..
                    } => {
                        for (j, (field, t)) in fields.iter().zip(&types).enumerate() {
                            self.require_pattern(
                                bc,
                                payload.clone().field(j as u32),
                                t,
                                field,
                                fail,
                            );
                        }
                    }
                    P::Struct { fields, .. }
                    | P::EnumShorthand {
                        payload: HirEnumPatPayload::Struct { fields, .. },
                        ..
                    } => {
                        for field in fields {
                            let Some(&j) = self
                                .enum_variant_fields
                                .get(&(*eid, i as u32))
                                .and_then(|map| map.get(&field.name))
                            else {
                                return self.pattern_error(pat, "unknown variant field");
                            };
                            if let Some(inner) = &field.pattern {
                                self.require_pattern(
                                    bc,
                                    payload.clone().field(j as u32),
                                    &types[j],
                                    inner,
                                    fail,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

impl BodyCtx {
    pub(super) fn literal_index(&mut self, i: usize, span: MirSpan) -> LocalId {
        let id = self.new_temp(Type::U32, span);
        self.emit(Statement::Assign {
            place: Place::local(id),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(i as u32))),
            span,
        });
        id
    }
}

impl MirLowerCtx<'_> {
    // Bind only after the entire pattern has succeeded, so a failed later
    // field never consumes a value required by another arm.
    pub(super) fn bind_alternatives(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        borrowed: bool,
        span: MirSpan,
    ) {
        let HirPatternKind::Or(alts) = &pat.kind else { return };
        // Plain let skips the match test, but an exhaustive union can still
        // bind the same name from different projections on each branch.
        if !bc.selectors.contains_key(&pat.id) {
            let mut names = Vec::new();
            collect_pattern_locals(pat, &mut names);
            if names.is_empty() {
                return;
            }
            let fail = bc.func.add_block();
            bc.func.block_mut(fail).set_term(Terminator::Trap {
                code: TrapCode::Unreachable,
                span,
            });
            self.require_pattern(bc, place.clone(), ty, pat, fail);
        }
        let selector = bc.selectors[&pat.id];
        let join = bc.func.add_block();
        let dispatch = bc.cur_block;
        let mut targets = Vec::new();
        let mut shared = HashMap::new();
        for (i, alt) in alts.iter().enumerate() {
            bc.cur_block = bc.func.add_block();
            targets.push((i as u64, bc.cur_block));
            if borrowed {
                self.bind_pattern_by_ref(bc, place.clone(), ty, alt, span);
            } else {
                self.bind_pattern_mir(bc, place.clone(), ty, alt, span);
            }
            let mut ids = Vec::new();
            collect_pattern_locals(alt, &mut ids);
            let mut seen = std::collections::HashSet::new();
            for id in ids {
                let Some(&src) = bc.locals.get(&id) else {
                    return self.pattern_error(alt, "missing pattern binding");
                };
                let decl = bc.func.locals[src.index()].clone();
                let key = (decl.name, decl.ty, decl.mutable);
                if i == 0 {
                    shared.entry(key.clone()).or_insert_with(|| {
                        bc.func.add_local(key.0.clone(), key.1.clone(), key.2, span)
                    });
                }
                let Some(&dest) = shared.get(&key) else {
                    return self.pattern_error(
                        alt,
                        "alternatives must bind the same names with matching types and mutability",
                    );
                };
                if seen.insert(key) {
                    bc.emit(Statement::Assign {
                        place: Place::local(dest),
                        rvalue: Rvalue::Use(self.read_place_op(&bc.func, Place::local(src))),
                        span,
                    });
                }
                if bc.is_ref_param.get(&src).copied().unwrap_or(false) {
                    bc.is_ref_param.insert(dest, true);
                }
                bc.locals.insert(id, dest);
            }
            if seen.len() != shared.len() {
                return self.pattern_error(alt, "alternatives must bind the same names");
            }
            bc.func
                .block_mut(bc.cur_block)
                .set_term(Terminator::Goto(join));
        }
        let otherwise = bc.func.add_block();
        bc.func.block_mut(otherwise).set_term(Terminator::Trap {
            code: TrapCode::Unreachable,
            span,
        });
        bc.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
            discr: Operand::Copy(Place::local(selector)),
            targets,
            otherwise,
            span,
        });
        bc.cur_block = join;
    }
}

impl MirLowerCtx<'_> {
    // Cut cycles at buffer edges. Register each signature before expanding
    // its body so mutually recursive payloads can refer to each other.
    pub(super) fn prepare_comparisons(&mut self, ty: &Type, path: &mut Vec<ElemTypeId>) {
        match ty {
            Type::Table(id) if self.module.table_types[id.index()].buffer.is_some() => {
                if self.comparison_helpers.contains_key(id) {
                    return;
                }
                let item = self.module.table_types[id.index()].elem_ty.clone();
                if path.contains(id) {
                    self.comparison_helper(*id, item);
                    return;
                }
                path.push(*id);
                self.prepare_comparisons(&item, path);
                path.pop();
            }
            Type::Struct(id) => {
                for i in 0..self.module.structs[id.index()].fields.len() {
                    let field = self.module.structs[id.index()].fields[i].ty.clone();
                    self.prepare_comparisons(&field, path);
                }
            }
            Type::Enum(id) => {
                for i in 0..self.module.enums[id.index()].variants.len() {
                    let fields = self.module.enums[id.index()].variants[i].payload.clone();
                    for field in fields {
                        self.prepare_comparisons(&field, path);
                    }
                }
            }
            Type::Array(t, _) | Type::Slice { elem: t, .. } => self.prepare_comparisons(t, path),
            Type::Tuple(items) => {
                for item in items {
                    self.prepare_comparisons(item, path);
                }
            }
            _ => {}
        }
    }

    fn comparison_helper(&mut self, id: ElemTypeId, item: Type) {
        let span = MirSpan::synthetic();
        let view = Type::Slice { elem: Box::new(item.clone()), mutable: false };
        let mut func = Function::new(format!("__slime_eq_buffer_{}", id.0), Type::Bool, span);
        let args = ["left", "right"].map(|name| {
            let local = func.add_param(name, view.clone(), false, span);
            if let Some(shape) = self.module.buffer_narrow_shape(id) {
                let shape = match shape {
                    slime_mir::NarrowShape::Bits(_) => shape,
                    other => slime_mir::NarrowShape::Array(Box::new(other)),
                };
                core::types::insert_local_shape(&mut func, local, shape);
            }
            Operand::copy_local(local)
        });
        let start = func.add_block();
        func.entry_block = start;
        let fid = self.module.add_function(func);
        self.comparison_helpers.insert(id, fid);
        self.prepare_comparisons(&item, &mut Vec::new());
        let mut body = BodyCtx::empty(self.module.functions[fid.index()].clone(), start);
        let value = self.aggregate_eq(&mut body, args, &view, None, true, span);
        body.func.block_mut(body.cur_block).set_term(Terminator::Return { value, span });
        self.module.functions[fid.index()] = body.func;
    }

    pub(super) fn aggregate_eq(
        &self,
        bc: &mut BodyCtx,
        operands: [Operand; 2],
        ty: &Type,
        chk_ty: Option<&Ty>,
        equal: bool,
        span: MirSpan,
    ) -> Operand {
        // Equality observes both operands. Moving a non-copy aggregate
        // into a temporary would also transfer all of its buffer owners.
        let [lhs, rhs] = operands.map(|value| match value {
            Operand::Copy(place) | Operand::Move(place) => place,
            value => Place::local(bc.value_local(value, ty.clone(), span)),
        });
        let fail = bc.func.add_block();
        let join = bc.func.add_block();
        let result = bc.new_temp(Type::Bool, span);
        self.require_equal(bc, [lhs, rhs], ty, chk_ty, fail, span);
        for (block, value) in [(bc.cur_block, equal), (fail, !equal)] {
            bc.cur_block = block;
            bc.emit(Statement::Assign {
                place: Place::local(result),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(value))),
                span,
            });
            bc.func.block_mut(block).set_term(Terminator::Goto(join));
        }
        bc.cur_block = join;
        Operand::copy_local(result)
    }

    // MIR uses the same integer carrier for u8, u16 and u32. Retain
    // nominal field types when projecting slices so their loads use the
    // element stride from the source declaration, including substitutions.
    fn comparison_field(
        &self,
        owner: Option<&Ty>,
        variant: Option<usize>,
        index: usize,
    ) -> Option<Ty> {
        let Ty::Named(id, args) = owner? else { return None };
        let field = if let Some(i) = variant {
            match &self.hir.enums.get(id)?.variants.get(i)?.kind {
                HirVariantKind::Unit => return None,
                HirVariantKind::Tuple(fields) => fields.get(index)?,
                HirVariantKind::Struct(fields) => &fields.get(index)?.ty,
            }
        } else {
            &self.hir.structs.get(id)?.fields.get(index)?.ty
        };
        let ty = slime_check::resolve_hir_type(self.hir, field);
        Some(slime_check::ty::subst_ty(&ty, args))
    }

    fn require_equal(
        &self,
        bc: &mut BodyCtx,
        [l, r]: [Place; 2],
        ty: &Type,
        chk_ty: Option<&Ty>,
        fail: BlockId,
        span: MirSpan,
    ) {
        let chk_ty = match chk_ty {
            Some(Ty::View(inner) | Ty::MutView(inner)) => Some(inner.as_ref()),
            other => other,
        };
        match ty {
            Type::Enum(id) => {
                let left = bc.value(Type::U32, Rvalue::EnumTag(l.clone()), span);
                let right = bc.value(Type::U32, Rvalue::EnumTag(r.clone()), span);
                bc.compare(left.clone(), BinOp::Eq, right, fail, span);
                let variants = &self.module.enums[id.index()].variants;
                if variants.iter().all(|v| v.payload.is_empty()) {
                    return;
                }
                let dispatch = bc.cur_block;
                let pass = bc.func.add_block();
                let mut targets = Vec::new();
                for (i, v) in variants.iter().enumerate() {
                    if v.payload.is_empty() {
                        continue;
                    }
                    bc.cur_block = bc.func.add_block();
                    targets.push((i as u64, bc.cur_block));
                    for (j, t) in v.payload.iter().enumerate() {
                        let project = |p: Place| p.downcast(i as u32).field(j as u32);
                        let nominal = self.comparison_field(chk_ty, Some(i), j);
                        let payload_chk = match chk_ty {
                            Some(Ty::Option(inner)) if j == 0 => Some(inner.as_ref()),
                            Some(Ty::Result(ok, err)) if j == 0 => {
                                Some(if i == 0 { ok.as_ref() } else { err.as_ref() })
                            }
                            _ => nominal.as_ref(),
                        };
                        self.require_equal(
                            bc,
                            [project(l.clone()), project(r.clone())],
                            t,
                            payload_chk,
                            fail,
                            span,
                        );
                    }
                    bc.func
                        .block_mut(bc.cur_block)
                        .set_term(Terminator::Goto(pass));
                }
                bc.func.block_mut(dispatch).set_term(Terminator::SwitchInt {
                    discr: left,
                    targets,
                    otherwise: pass,
                    span,
                });
                bc.cur_block = pass;
            }
            Type::Table(id) if self.module.table_types[id.index()].buffer.is_some() => {
                let lhs = Place::local(self.buffer_view(bc, l, false, span));
                let rhs = Place::local(self.buffer_view(bc, r, false, span));
                if let Some(&fid) = self.comparison_helpers.get(id) {
                    let result = bc.new_temp(Type::Bool, span);
                    let next = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
                        callee: Operand::FuncRef(fid),
                        args: vec![Operand::Copy(lhs), Operand::Copy(rhs)],
                        dst: Some(Place::local(result)),
                        next,
                        span,
                    });
                    bc.cur_block = next;
                    bc.require(Operand::copy_local(result), fail, span);
                    return;
                }
                let view_ty = self.place_ty(&bc.func, &lhs);
                self.require_equal(bc, [lhs, rhs], &view_ty, chk_ty, fail, span);
            }
            Type::Array(elem, _) | Type::Slice { elem, .. } => {
                let width = match chk_ty {
                    Some(Ty::Str | Ty::String) => Some(8),
                    Some(Ty::Slice(elem)) => match elem.as_ref() {
                        Ty::Int(IntTy::U8 | IntTy::I8) => Some(8),
                        Ty::Int(IntTy::U16 | IntTy::I16) => Some(16),
                        _ => None,
                    },
                    _ => None,
                };
                let (l, r) = if let (Type::Slice { .. }, Some(bits)) = (ty, width) {
                    let bind = |bc: &mut BodyCtx, p: Place| {
                        if p.is_plain_local() && bc.func.narrow_views.get(&p.local) == Some(&bits) {
                            return p;
                        }
                        let tmp = bc.new_temp(ty.clone(), span);
                        bc.func.narrow_views.insert(tmp, bits);
                        bc.emit(Statement::Assign {
                            place: Place::local(tmp),
                            rvalue: Rvalue::Use(Operand::Copy(p)),
                            span,
                        });
                        Place::local(tmp)
                    };
                    (bind(bc, l), bind(bc, r))
                } else {
                    (l, r)
                };
                let length = match ty {
                    Type::Array(_, len) => Operand::Const(ConstValue::U32(*len)),
                    _ => {
                        let left = bc.value(Type::U32, Rvalue::Len(l.clone()), span);
                        let right = bc.value(Type::U32, Rvalue::Len(r.clone()), span);
                        bc.compare(left.clone(), BinOp::Eq, right, fail, span);
                        left
                    }
                };
                let index = bc.literal_index(0, span);
                let head = bc.func.add_block();
                let done = bc.func.add_block();
                bc.func
                    .block_mut(bc.cur_block)
                    .set_term(Terminator::Goto(head));
                bc.cur_block = head;
                bc.compare(
                    Operand::copy_local(index),
                    BinOp::Lt,
                    length,
                    done,
                    span,
                );
                let elem_chk = match chk_ty {
                    Some(Ty::Array(e, _) | Ty::Slice(e) | Ty::VecList(e)) => Some(e.as_ref()),
                    _ => None,
                };
                self.require_equal(bc, [l.index(index), r.index(index)], elem, elem_chk, fail, span);
                bc.emit(Statement::Assign {
                    place: Place::local(index),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(index),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                });
                bc.func
                    .block_mut(bc.cur_block)
                    .set_term(Terminator::Goto(head));
                bc.cur_block = done;
            }
            Type::Struct(id) => {
                for (i, f) in self.module.structs[id.index()].fields.iter().enumerate() {
                    self.require_equal(
                        bc,
                        [l.clone().field(i as u32), r.clone().field(i as u32)],
                        &f.ty,
                        self.comparison_field(chk_ty, None, i).as_ref(),
                        fail,
                        span,
                    );
                }
            }
            Type::Tuple(types) => {
                for (i, t) in types.iter().enumerate() {
                    let elem_chk = match chk_ty {
                        Some(Ty::Tuple(ts)) => ts.get(i),
                        _ => None,
                    };
                    self.require_equal(
                        bc,
                        [l.clone().field(i as u32), r.clone().field(i as u32)],
                        t,
                        elem_chk,
                        fail,
                        span,
                    );
                }
            }
            Type::Handle(_) => {
                let lp = bc.value(
                    Type::Tuple(vec![Type::U32, Type::U32, Type::U32]),
                    Rvalue::HandleParts(Operand::Copy(l)),
                    span,
                );
                let rp = bc.value(
                    Type::Tuple(vec![Type::U32, Type::U32, Type::U32]),
                    Rvalue::HandleParts(Operand::Copy(r)),
                    span,
                );
                let (Operand::Copy(lp) | Operand::Move(lp)) = lp else { unreachable!("handle parts") };
                let (Operand::Copy(rp) | Operand::Move(rp)) = rp else { unreachable!("handle parts") };
                for idx in 0..3u32 {
                    bc.compare(
                        Operand::Copy(lp.clone().field(idx)),
                        BinOp::Eq,
                        Operand::Copy(rp.clone().field(idx)),
                        fail,
                        span,
                    );
                }
            }
            Type::Unit => {}
            _ => bc.compare(Operand::Copy(l), BinOp::Eq, Operand::Copy(r), fail, span),
        }
    }
}
