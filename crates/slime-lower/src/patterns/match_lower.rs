use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_match(
        &mut self,
        bc: &mut BodyCtx,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        match_hir_id: HirId,
        expected_ty: Option<&Type>,
        span: MirSpan,
    ) -> Operand {
        let sc_op = self.lower_expr(bc, scrutinee);
        let sc_ty = self.operand_ty(&bc.func, &sc_op);
        // Read parameters and indexed elements stay in their original storage.
        // Only an owned scrutinee can transfer ownership into an arm.
        let (scrutinee_place, borrowed) = match sc_op {
            Operand::Move(place) if place.projections.iter().any(|p| {
                matches!(p, Projection::Deref | Projection::Index(_))
            }) => (place, true),
            // Inspect the discriminant in place. Moving an entire enum
            // field up front partially consumes the parent even on an
            // arm that only copies a scalar. Bind payloads in the chosen
            // arm so the move checker sees exactly which field moved.
            Operand::Move(place) if matches!(sc_ty, Type::Enum(_))
                && !self.module.is_type_linear(&sc_ty) => (place, false),
            op => {
                let tmp = bc.new_temp(sc_ty.clone(), span);
                if self.module.is_type_linear(&sc_ty) {
                    self.module.unpacked_linear_temps.entry(bc.func.id).or_default().insert(tmp);
                }
                if let Some(ty) = self.check.expr_types.get(&scrutinee.id) {
                    self.track_secret_local(bc, tmp, ty);
                }
                bc.emit(Statement::Assign {
                    place: Place::local(tmp),
                    rvalue: Rvalue::Use(op),
                    span,
                });
                (Place::local(tmp), false)
            }
        };
        let out_ty = expected_ty.cloned().unwrap_or_else(|| {
            self.check
                .expr_types
                .get(&match_hir_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit)
        });
        let out = if out_ty != Type::Unit {
            Some(bc.new_temp(out_ty.clone(), span))
        } else {
            None
        };
        let join_bb = bc.func.add_block();
        let mut any_open = false;

        for arm in arms {
            if bc.terminated {
                break;
            }
            let next_bb = bc.func.add_block();
            self.require_pattern(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, next_bb);
            // A failing guard must leave an owned payload for subsequent arms.
            let defer_move = !borrowed && arm.guard.is_some() && !self.module.is_type_copy(&sc_ty);
            let saved = defer_move.then(|| (bc.locals.clone(), bc.is_ref_param.clone()));
            bc.owned_scopes.push(Vec::new());
            bc.scope_drop_locals.push((bc.loop_stack.len(), Vec::new()));
            if borrowed || defer_move {
                self.bind_pattern_by_ref(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
            } else {
                if let Some(ty) = self.check.expr_types.get(&scrutinee.id) {
                    self.collect_secret_pattern_locals(bc, ty, &arm.pattern);
                }
                self.bind_pattern_mir(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
            }
            if let Some(guard) = &arm.guard {
                let cond = self.lower_expr(bc, guard);
                if let Some((locals, refs)) = saved {
                    bc.locals = locals;
                    bc.is_ref_param = refs;
                }
                if bc.terminated {
                    bc.owned_scopes.pop();
                    bc.scope_drop_locals.pop();
                    bc.cur_block = next_bb;
                    bc.terminated = false;
                    continue;
                }
                let guard_secrets: Vec<LocalId> = if !borrowed && !defer_move {
                    bc.scope_drop_locals
                        .last()
                        .map(|(_, v)| {
                            v.iter()
                                .copied()
                                .filter(|ml| bc.func.secret_locals.contains(ml))
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let guard_else = if !guard_secrets.is_empty() {
                    let gfail = bc.func.add_block();
                    let saved_bb = bc.cur_block;
                    bc.cur_block = gfail;
                    for ml in guard_secrets.into_iter().rev() {
                        bc.emit(Statement::StorageDead { local: ml, span });
                    }
                    bc.func.block_mut(gfail).set_term(Terminator::Goto(next_bb));
                    bc.cur_block = saved_bb;
                    gfail
                } else {
                    next_bb
                };
                let body_bb = bc.func.add_block();
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                    cond, then_block: body_bb, else_block: guard_else, span: Self::mir_span(guard.span),
                });
                bc.cur_block = body_bb;
                if defer_move {
                    if let Some(ty) = self.check.expr_types.get(&scrutinee.id) {
                        self.collect_secret_pattern_locals(bc, ty, &arm.pattern);
                    }
                    self.bind_pattern_mir(bc, scrutinee_place.clone(), &sc_ty, &arm.pattern, span);
                }
            }
            let val = if out_ty != Type::Unit {
                self.lower_expr_coerced(bc, &arm.body, &out_ty, Self::mir_span(arm.body.span))
            } else {
                self.lower_expr(bc, &arm.body)
            };
            if !bc.terminated {
                if let Some(ol) = out {
                    t10::mark_moved_expr(bc, &arm.body);
                    bc.emit(Statement::Assign {
                        place: Place::local(ol),
                        rvalue: Rvalue::Use(val),
                        span,
                    });
                }
                self.emit_pop_owned_scope(bc, span);
                if let Some((_, drops)) = bc.scope_drop_locals.pop() {
                    for ml in drops.into_iter().rev() {
                        bc.emit(Statement::StorageDead { local: ml, span });
                    }
                }
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
                any_open = true;
            } else {
                bc.owned_scopes.pop();
                bc.scope_drop_locals.pop();
            }
            bc.cur_block = next_bb;
            bc.terminated = false;
        }
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Trap {
                code: TrapCode::Unreachable,
                span,
            });
        }
        bc.cur_block = join_bb;
        bc.terminated = !any_open;
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }

    pub(crate) fn bind_pattern_by_ref(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) {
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
            HirPatternKind::Binding { local, name, subpattern, .. } => {
                if self.module.is_type_copy(ty) {
                    let ml = bc.func.add_local(name.clone(), ty.clone(), false, span);
                    if let Some(shape) = bc.func.place_narrow_shape(&self.module, &place) {
                        crate::mir_lower::core::types::insert_local_shape(&mut bc.func, ml, shape);
                    }
                    bc.locals.insert(*local, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(Operand::Copy(place.clone())),
                        span,
                    });
                } else {
                    let ref_ty = Type::Ref {
                        mutable: false,
                        inner: Box::new(ty.clone()),
                    };
                    let ml = bc.func.add_local(name.clone(), ref_ty, false, span);
                    if let Some(shape) = bc.func.place_narrow_shape(&self.module, &place) {
                        crate::mir_lower::core::types::insert_local_shape(&mut bc.func, ml, shape);
                    }
                    bc.locals.insert(*local, ml);
                    bc.is_ref_param.insert(ml, true);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Borrow {
                            mutable: false,
                            place: place.clone(),
                        },
                        span,
                    });
                }
                if let Some(inner) = subpattern {
                    self.bind_pattern_by_ref(bc, place, ty, inner, span);
                }
            }
            HirPatternKind::Tuple(patterns) => {
                if let Type::Tuple(types) = ty {
                    for (i, (field, pattern)) in types.iter().zip(patterns).enumerate() {
                        self.bind_pattern_by_ref(bc, place.clone().field(i as u32), field, pattern, span);
                    }
                }
            }
            HirPatternKind::Slice(items) => {
                if let Type::Array(elem, _) | Type::Slice { elem, .. } = ty {
                    for (i, item) in items.iter().enumerate() {
                        let index = bc.literal_index(i, span);
                        self.bind_pattern_by_ref(bc, place.clone().index(index), elem, item, span);
                    }
                }
            }
            HirPatternKind::Struct { res, fields, .. } => match ty {
                Type::Struct(sid) => {
                    for f in fields {
                        let Some(&i) = self.struct_fields[sid].get(&f.name) else { continue };
                        let field_ty = self.module.structs[sid.index()].fields[i].ty.clone();
                        let source = place.clone().field(i as u32);
                        if let Some(local) = f.shorthand_local {
                            if self.module.is_type_copy(&field_ty) {
                                let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                bc.locals.insert(local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(Operand::Copy(source)),
                                    span,
                                });
                            } else {
                                let ref_ty = Type::Ref {
                                    mutable: false,
                                    inner: Box::new(field_ty),
                                };
                                let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                bc.locals.insert(local, ml);
                                bc.is_ref_param.insert(ml, true);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: source,
                                    },
                                    span,
                                });
                            }
                        } else if let Some(inner) = &f.pattern {
                            self.bind_pattern_by_ref(bc, source, &field_ty, inner, span);
                        }
                    }
                }
                Type::Enum(eid) => {
                    if let Resolution::Variant(_, vidx) = res {
                        let vidx = *vidx as u32;
                        let types = self.module.enums[eid.index()].variants[vidx as usize].payload.clone();
                        for f in fields {
                            let Some(&j) = self
                                .enum_variant_fields
                                .get(&(*eid, vidx))
                                .and_then(|map| map.get(&f.name))
                            else {
                                continue;
                            };
                            let source = place.clone().downcast(vidx).field(j as u32);
                            if let Some(local) = f.shorthand_local {
                                let field_ty = types[j].clone();
                                if self.module.is_type_copy(&field_ty) {
                                    let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(Operand::Copy(source)),
                                        span,
                                    });
                                } else {
                                    let ref_ty = Type::Ref {
                                        mutable: false,
                                        inner: Box::new(field_ty),
                                    };
                                    let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.is_ref_param.insert(ml, true);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: source,
                                        },
                                        span,
                                    });
                                }
                            } else if let Some(inner) = &f.pattern {
                                self.bind_pattern_by_ref(bc, source, &types[j], inner, span);
                            }
                        }
                    }
                }
                _ => {}
            },
            HirPatternKind::TupleStruct { res, segments, fields, .. } => {
                let vidx = match res {
                    Resolution::Builtin(BuiltinSym::Some) => 1u32,
                    Resolution::Builtin(BuiltinSym::None | BuiltinSym::Ok) => 0u32,
                    Resolution::Builtin(BuiltinSym::Err) => 1u32,
                    Resolution::Builtin(
                        BuiltinSym::RecvState
                        | BuiltinSym::SendOwnedResult
                        | BuiltinSym::RecvWaitResult
                        | BuiltinSym::SendWaitResult
                        | BuiltinSym::WaitEvent,
                    ) => {
                        let Type::Enum(eid) = ty else { return };
                        let Some(vname) = segments.get(1) else { return };
                        let Some(pos) = self.module.enums[eid.index()]
                            .variants
                            .iter()
                            .position(|v| &v.name == vname)
                        else {
                            return;
                        };
                        pos as u32
                    }
                    Resolution::Variant(_, i) => *i as u32,
                    _ => return,
                };
                if let Type::Enum(eid) = ty {
                    let payload = self.module.enums[eid.index()].variants[vidx as usize].payload.clone();
                    for (j, (pt, f)) in payload.iter().zip(fields).enumerate() {
                        self.bind_pattern_by_ref(
                            bc,
                            place.clone().downcast(vidx).field(j as u32),
                            pt,
                            f,
                            span,
                        );
                    }
                }
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                let Type::Enum(eid) = ty else { return };
                let Some(vidx) = self.module.enums[eid.index()]
                    .variants
                    .iter()
                    .position(|v| &v.name == name)
                else {
                    return;
                };
                let types = self.module.enums[eid.index()].variants[vidx].payload.clone();
                match payload {
                    HirEnumPatPayload::Unit => {}
                    HirEnumPatPayload::Tuple(fields) => {
                        for (j, (pt, f)) in types.iter().zip(fields).enumerate() {
                            self.bind_pattern_by_ref(
                                bc,
                                place.clone().downcast(vidx as u32).field(j as u32),
                                pt,
                                f,
                                span,
                            );
                        }
                    }
                    HirEnumPatPayload::Struct { fields, .. } => {
                        for f in fields {
                            let Some(&j) = self
                                .enum_variant_fields
                                .get(&(*eid, vidx as u32))
                                .and_then(|map| map.get(&f.name))
                            else {
                                continue;
                            };
                            let source = place.clone().downcast(vidx as u32).field(j as u32);
                            if let Some(local) = f.shorthand_local {
                                let field_ty = types[j].clone();
                                if self.module.is_type_copy(&field_ty) {
                                    let ml = bc.func.add_local(f.name.clone(), field_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(Operand::Copy(source)),
                                        span,
                                    });
                                } else {
                                    let ref_ty = Type::Ref {
                                        mutable: false,
                                        inner: Box::new(field_ty),
                                    };
                                    let ml = bc.func.add_local(f.name.clone(), ref_ty, false, span);
                                    bc.locals.insert(local, ml);
                                    bc.is_ref_param.insert(ml, true);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Borrow {
                                            mutable: false,
                                            place: source,
                                        },
                                        span,
                                    });
                                }
                            } else if let Some(inner) = &f.pattern {
                                self.bind_pattern_by_ref(bc, source, &types[j], inner, span);
                            }
                        }
                    }
                }
            }
            HirPatternKind::Or(_) => self.bind_alternatives(bc, place, ty, pat, true, span),
            HirPatternKind::Wildcard
            | HirPatternKind::Range { .. }
            | HirPatternKind::Literal { .. }
            | HirPatternKind::Path(..)
            | HirPatternKind::Error => {}
        }
    }

    pub(crate) fn bind_pattern_mir(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        ty: &Type,
        pat: &HirPattern,
        span: MirSpan,
    ) {
        if let Type::Ref { mutable, inner } = ty {
            if !matches!(pat.kind, HirPatternKind::Binding { .. } | HirPatternKind::Wildcard) {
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
                self.bind_pattern_by_ref(bc, base.deref(), inner, pat, span);
                return;
            }
        }
        match &pat.kind {
            HirPatternKind::Binding { local, name, is_mut, subpattern } => {
                let is_ref = matches!(ty, Type::Ref { .. });
                let ml = bc.func.add_local(name.clone(), ty.clone(), *is_mut, span);
                if let Some(shape) = bc.func.place_narrow_shape(&self.module, &place) {
                    crate::mir_lower::core::types::insert_local_shape(&mut bc.func, ml, shape);
                }
                bc.locals.insert(*local, ml);
                if is_ref {
                    bc.is_ref_param.insert(ml, true);
                }
                bc.emit(Statement::Assign {
                    place: Place::local(ml),
                    rvalue: Rvalue::Use(self.read_place_op(&bc.func, place)),
                    span,
                });
                if !is_ref {
                    t10::track_owned_local(&self.module, bc, ml);
                    Self::record_secret_binding(bc, *local, ml);
                }
                if let Some(inner) = subpattern {
                    self.bind_pattern_mir(bc, Place::local(ml), ty, inner, span);
                }
            }
            HirPatternKind::Or(_) => self.bind_alternatives(bc, place, ty, pat, false, span),
            HirPatternKind::Slice(items) => {
                if let Type::Array(elem, _) | Type::Slice { elem, .. } = ty {
                    for (i, item) in items.iter().enumerate() {
                        let index = bc.literal_index(i, span);
                        self.bind_pattern_mir(bc, place.clone().index(index), elem, item, span);
                    }
                }
            }
            HirPatternKind::Struct { fields, .. } if matches!(ty, Type::Struct(_)) => {
                let Type::Struct(sid) = ty else { unreachable!() };
                for f in fields {
                    let Some(&i) = self.struct_fields[sid].get(&f.name) else { continue };
                    let field_ty = self.module.structs[sid.index()].fields[i].ty.clone();
                    let source = place.clone().field(i as u32);
                    if let Some(local) = f.shorthand_local {
                        let ml = bc.func.add_local(f.name.clone(), field_ty, f.is_mut, span);
                        bc.locals.insert(local, ml);
                        bc.emit(Statement::Assign {
                            place: Place::local(ml),
                            rvalue: Rvalue::Use(self.read_place_op(&bc.func, source)),
                            span,
                        });
                        Self::record_secret_binding(bc, local, ml);
                    } else if let Some(inner) = &f.pattern {
                        self.bind_pattern_mir(bc, source, &field_ty, inner, span);
                    }
                }
            }
            HirPatternKind::Tuple(patterns) => {
                if let Type::Tuple(types) = ty {
                    // The scrutinee is already stable. Bind each projection directly so a
                    // Copy field inside an @ pattern never consumes its enclosing tuple.
                    for (i, (field, pattern)) in types.iter().zip(patterns).enumerate() {
                        self.bind_pattern_mir(bc, place.clone().field(i as u32), field, pattern, span);
                    }
                }
            }
            HirPatternKind::TupleStruct { res, segments, fields, .. } => {
                let vidx = match res {
                    Resolution::Builtin(BuiltinSym::Some) => 1u32,
                    Resolution::Builtin(BuiltinSym::None) => 0u32,
                    Resolution::Builtin(BuiltinSym::Ok) => 0u32,
                    Resolution::Builtin(BuiltinSym::Err) => 1u32,
                    Resolution::Builtin(
                        BuiltinSym::RecvState
                        | BuiltinSym::SendOwnedResult
                        | BuiltinSym::RecvWaitResult
                        | BuiltinSym::SendWaitResult
                        | BuiltinSym::WaitEvent,
                    ) => {
                        let Type::Enum(eid) = ty else { return };
                        let Some(vname) = segments.get(1) else { return };
                        let Some(pos) = self.module.enums[eid.index()]
                            .variants
                            .iter()
                            .position(|v| &v.name == vname)
                        else {
                            return;
                        };
                        pos as u32
                    }
                    Resolution::Variant(_, i) => *i as u32,
                    _ => {
                        if let Type::Enum(eid) = ty {
                            if self.module.enums[eid.index()]
                                .variants
                                .get(1)
                                .is_some_and(|v| v.name == "Some")
                            {
                                1u32
                            } else {
                                0u32
                            }
                        } else {
                            0u32
                        }
                    }
                };
                if let Type::Enum(eid) = ty {
                    let payload = self.module.enums[eid.index()].variants[vidx as usize]
                        .payload
                        .clone();
                    for (i, fp) in fields.iter().enumerate() {
                        let fty = payload.get(i).cloned().unwrap_or(Type::Unit);
                        self.bind_pattern_mir(bc, place.clone().downcast(vidx).field(i as u32), &fty, fp, span);
                    }
                }
            }
            HirPatternKind::Struct { res: Resolution::Variant(_, index), fields, .. } => {
                if let Type::Enum(eid) = ty {
                    self.bind_variant_fields(bc, place, *eid, *index, fields, span);
                }
            }
            HirPatternKind::EnumShorthand { name, payload } => {
                if let Type::Enum(eid) = ty {
                    if let Some(vidx) = self.module.enums[eid.index()]
                        .variants
                        .iter()
                        .position(|v| v.name == *name)
                    {
                        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
                        match payload {
                            HirEnumPatPayload::Unit => {}
                            HirEnumPatPayload::Tuple(ps) => {
                                for (i, fp) in ps.iter().enumerate() {
                                    let fty = p_tys.get(i).cloned().unwrap_or(Type::Unit);
                                    self.bind_pattern_mir(
                                        bc,
                                        place.clone().downcast(vidx as u32).field(i as u32),
                                        &fty,
                                        fp,
                                        span,
                                    );
                                }
                            }
                            HirEnumPatPayload::Struct { fields, .. } => {
                                self.bind_variant_fields(bc, place, *eid, vidx, fields, span);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn bind_variant_fields(
        &mut self,
        bc: &mut BodyCtx,
        place: Place,
        eid: EnumId,
        vidx: usize,
        fields: &[slime_hir::HirStructPatField],
        span: MirSpan,
    ) {
        let p_tys = self.module.enums[eid.index()].variants[vidx].payload.clone();
        let fmap = self
            .enum_variant_fields
            .get(&(eid, vidx as u32))
            .cloned()
            .unwrap_or_default();
        for f in fields {
            if let Some(&fi) = fmap.get(&f.name) {
                let fty = p_tys.get(fi).cloned().unwrap_or(Type::Unit);
                let fplace = place.clone().downcast(vidx as u32).field(fi as u32);
                if let Some(hl) = f.shorthand_local {
                    let ml = bc.func.add_local(f.name.clone(), fty, f.is_mut, span);
                    bc.locals.insert(hl, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(
                            self.read_place_op(&bc.func, fplace),
                        ),
                        span,
                    });
                    Self::record_secret_binding(bc, hl, ml);
                } else if let Some(ref sub) = f.pattern {
                    self.bind_pattern_mir(bc, fplace, &fty, sub, span);
                }
            }
        }
    }
}
