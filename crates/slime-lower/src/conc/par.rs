use super::*;

impl<'a> MirLowerCtx<'a> {

    /// Lowers contextual `par for x in iter { body }` into `MirIntrinsic::ParForReduce`.
    pub(crate) fn lower_par_for(
        &mut self,
        bc: &mut BodyCtx,
        for_expr: &HirExpr,
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Operand {
        let out_chk = self
            .check
            .expr_types
            .get(&call_hir_id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            .unwrap_or(Ty::Unit);
        let elem_ty = self.lower_checked_ty(&out_chk);
        let sum = self.lower_par_for_carrier(bc, for_expr, elem_ty, span);
        // Each merge adds modulo the carrier width. Projecting once at the
        // end preserves the low bits of every intermediate wrapping sum.
        crate::mir_lower::wrap_to_source_width(bc, Some(&out_chk), sum, span)
    }

    fn lower_par_for_carrier(
        &mut self,
        bc: &mut BodyCtx,
        for_expr: &HirExpr,
        elem_ty: Type,
        span: MirSpan,
    ) -> Operand {
        let HirExprKind::For { binders, iter, body, .. } = &for_expr.kind else {
            return Operand::Const(ConstValue::Unit);
        };
        let is_float = elem_ty.is_float();
        let zero = match elem_ty {
            Type::F64 => ConstValue::F64(0.0),
            Type::F32 => ConstValue::F32(0.0),
            Type::I64 => ConstValue::I64(0),
            Type::U64 => ConstValue::U64(0),
            Type::U32 | Type::Unit => ConstValue::U32(0),
            _ => ConstValue::I32(0),
        };

        if let HirExprKind::Range { start: Some(lo_e), end: Some(hi_e), inclusive } = &iter.kind {
            let r = ParRange { binders, lo_e, hi_e, inclusive: *inclusive, body, elem_ty, is_float, zero };
            return self.lower_par_for_range(bc, r, span);
        }

        // Sequence path (`Vec<T>`, `[T]`, `[T; N]`): expose a read-only `Slice`/`Array` + `len`,
        // pack sequence + any outer captures into `Shared<Env>`, and dispatch via `ParForReduce`.
        let src_chk = self
            .check
            .expr_types
            .get(&iter.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args));
        let (storage, len_u64) = match &src_chk {
            Some(Ty::VecList(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len32 = bc.value(Type::U32, Rvalue::TableLen { table: sp.clone() }, span);
                let len = crate::mir_lower::emit_cast(bc, slime_mir::CastKind::U32ToU64, len32, Type::U64, span);
                let view = self.buffer_view(bc, sp, false, span);
                (view, len)
            }
            Some(Ty::Array(_, Some(slime_check::ConstLen::Value(k)))) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                (holder, Operand::Const(ConstValue::U64(*k as u64)))
            }
            Some(Ty::Slice(_)) => {
                let sp = self.materialize_place(bc, iter, false, span);
                let len32 = bc.value(Type::U32, Rvalue::Len(sp.clone()), span);
                let len = crate::mir_lower::emit_cast(bc, slime_mir::CastKind::U32ToU64, len32, Type::U64, span);
                let st = self.place_ty(&bc.func, &sp);
                let holder = if sp.is_plain_local() { sp.local } else { bc.value_local(Operand::Copy(sp), st, span) };
                self.record_view_width(bc, holder, iter);
                (holder, len)
            }
            Some(Ty::ColumnsView { .. }) => {
                let view = self.materialize_place(bc, iter, false, span);
                let ty = self.place_ty(&bc.func, &view);
                if !matches!(ty, Type::ColumnsView { mutable: false, .. }) {
                    return self.unsupported_value(span, "parallel iteration requires a read-only column view");
                }
                let count = bc.value(Type::U32, Rvalue::ColumnsViewLen { view: view.clone() }, span);
                let len = crate::mir_lower::emit_cast(bc, slime_mir::CastKind::U32ToU64, count, Type::U64, span);
                (bc.value_local(Operand::Copy(view), ty, span), len)
            }
            _ => return self.unsupported_value(span, "unsupported parallel iteration source"),
        };
        let (idx_binder, item_binder) = par_binders(binders);
        let mut bound = Vec::from_iter(idx_binder.into_iter().chain(item_binder));
        let mut free_hls = Vec::new();
        crate::mir_lower::collect_free_locals_block(body, &mut bound, &mut free_hls);
        let mut captured = dedup_outer_locals(bc, free_hls);
        let src_ty = bc.func.locals[storage.index()].ty.clone();
        let mut extra_caps = vec![EnvCap { hl: None, ty: src_ty, op: Operand::copy_local(storage) }];
        let writes = if elem_ty == Type::Unit {
            let prev_extra = extra_caps.len();
            self.extract_disjoint_write_caps(bc, body, &mut captured, &mut extra_caps, span);
            let write_fields: Vec<u32> = ((captured.len() + prev_extra)..(captured.len() + extra_caps.len()))
                .map(|i| i as u32)
                .collect();
            (!write_fields.is_empty()).then_some(ParWriteSpec {
                write_fields,
                index_base: slime_mir::ParIndexBase::Zero,
                binder_signed_i32: false,
            })
        } else {
            None
        };
        let Some(env) = self.pack_locals_env(bc, &captured, extra_caps, true, span) else {
            return Operand::Const(zero);
        };
        self.emit_par_for_reduce(
            bc,
            ParReduceSpec {
                len_u64,
                ctx_op: env.ctx_u64.clone(),
                single_u64: None,
                env: Some(env),
                body,
                elem_ty,
                is_float,
                zero,
                mode: ParLeafMode::Seq { idx_binder, item_binder },
                writes,
            },
            span,
        )
    }

    pub(crate) fn lower_par_for_range(&mut self, bc: &mut BodyCtx, r: ParRange<'_>, span: MirSpan) -> Operand {
        let ParRange { binders, lo_e, hi_e, inclusive, body, elem_ty, is_float, zero } = r;
        let lo_val = self.lower_expr(bc, lo_e);
        let signed = self.operand_ty(&bc.func, &lo_val).is_signed_int();
        let lo_u64 = self.coerce_u64(bc, lo_val, span);
        // A Copy operand reads its place when consumed. Capture it before
        // evaluating an upper bound that might mutate that same place.
        let lo_u64 = bc.value(Type::U64, Rvalue::Use(lo_u64), span);
        let hi_val = self.lower_expr(bc, hi_e);
        let hi_u64 = self.coerce_u64(bc, hi_val, span);
        // Bias signed bounds into unsigned order so a range crossing
        // zero has the correct distance and a descending range is empty.
        let ordered = |bc: &mut BodyCtx, value| {
            if !signed {
                return value;
            }
            bc.value(Type::U64, Rvalue::BinaryOp {
                op: BinOp::BitXor, lhs: value, rhs: Operand::Const(ConstValue::U64(1 << 63)),
            }, span)
        };
        let lo = ordered(bc, lo_u64.clone());
        let hi = ordered(bc, hi_u64);
        let distance = bc.value(Type::U64, Rvalue::BinaryOp {
            op: BinOp::SatSub, lhs: hi.clone(), rhs: lo.clone(),
        }, span);
        let len_u64 = if inclusive {
            let nonempty = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: lo, rhs: hi }, span);
            bc.select_operand(Type::U64, nonempty, span,
                |bc| bc.value(Type::U64, Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd, lhs: distance, rhs: Operand::Const(ConstValue::U64(1)),
                }, span),
                |_| Operand::Const(ConstValue::U64(0)),
            )
        } else {
            distance
        };
        let lo_const = match &lo_e.kind {
            HirExprKind::Literal(slime_syntax::ast::Literal::Int { base, text, .. }) => {
                u64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
            }
            _ => None,
        };
        let (idx_binder, item_binder) = par_binders(binders);
        let mut bound = Vec::from_iter(idx_binder.into_iter().chain(item_binder));
        let mut free_hls = Vec::new();
        crate::mir_lower::collect_free_locals_block(body, &mut bound, &mut free_hls);
        let mut captured = dedup_outer_locals(bc, free_hls);
        let mut write_caps = Vec::new();
        if elem_ty == Type::Unit {
            self.extract_disjoint_write_caps(bc, body, &mut captured, &mut write_caps, span);
        }
        let write_fields: Vec<u32> = (captured.len()..(captured.len() + write_caps.len()))
            .map(|i| i as u32)
            .collect();
        let binder_ty = self
            .check
            .expr_types
            .get(&lo_e.id)
            .or_else(|| self.check.expr_types.get(&hi_e.id))
            .map(|t| self.lower_checked_ty(&slime_check::ty::subst_ty(t, &self.type_args)))
            .unwrap_or(Type::U64);

        let (single_u64, env, ctx_op, lo_source, writes) = match (lo_const, captured.as_slice(), write_caps.is_empty()) {
            (Some(lo), [], true) => (None, None, Operand::Const(ConstValue::U64(0)), LoSource::Const(lo), None),
            (Some(lo), [only], true) if bc.func.locals[bc.locals[only].index()].ty == Type::U64 => {
                (Some(*only), None, Operand::copy_local(bc.locals[only]), LoSource::Const(lo), None)
            }
            (None, [], true) => {
                let lo_ml = bc.value_local(lo_u64, Type::U64, span);
                (None, None, Operand::copy_local(lo_ml), LoSource::Ctx, None)
            }
            (Some(lo), _, _) => {
                let writes = (!write_fields.is_empty()).then_some(ParWriteSpec {
                    write_fields,
                    index_base: slime_mir::ParIndexBase::Const(lo),
                    binder_signed_i32: matches!(binder_ty, Type::I32),
                });
                let Some(env) = self.pack_locals_env(bc, &captured, write_caps, true, span) else {
                    return Operand::Const(zero);
                };
                let op = env.ctx_u64.clone();
                (None, Some(env), op, LoSource::Const(lo), writes)
            }
            (None, _, _) => {
                let lo_field = (captured.len() + write_caps.len()) as u32;
                let writes = (!write_fields.is_empty()).then_some(ParWriteSpec {
                    write_fields,
                    index_base: slime_mir::ParIndexBase::EnvField(lo_field),
                    binder_signed_i32: matches!(binder_ty, Type::I32),
                });
                write_caps.push(EnvCap { hl: None, ty: Type::U64, op: lo_u64 });
                let Some(env) = self.pack_locals_env(bc, &captured, write_caps, true, span) else {
                    return Operand::Const(zero);
                };
                let op = env.ctx_u64.clone();
                (None, Some(env), op, LoSource::EnvSlot, writes)
            }
        };
        self.emit_par_for_reduce(
            bc,
            ParReduceSpec {
                len_u64,
                ctx_op,
                single_u64,
                env,
                body,
                elem_ty,
                is_float,
                zero,
                mode: ParLeafMode::Range { idx_binder, item_binder, binder_ty, lo_source },
                writes,
            },
            span,
        )
    }

    fn extract_disjoint_write_caps(
        &mut self,
        bc: &mut BodyCtx,
        body: &HirBlock,
        captured: &mut Vec<HirLocal>,
        out_caps: &mut Vec<EnvCap>,
        span: MirSpan,
    ) {
        let mut write_hls = Vec::new();
        collect_disjoint_write_targets_block(body, &mut write_hls);
        for hl in write_hls {
            if !captured.contains(&hl) {
                continue;
            }
            let ml = bc.locals[&hl];
            let mut place = Place::local(ml);
            if bc.is_ref_param.get(&ml).copied().unwrap_or(false) {
                place = place.deref();
            }
            let pty = self.place_ty(&bc.func, &place);
            let shape = bc.func.place_narrow_shape(&self.module, &place);
            let slice_cap = match pty {
                Type::Table(_) => {
                    let view = self.buffer_view(bc, place, true, span);
                    let sty = bc.func.locals[view.index()].ty.clone();
                    Some((sty, Operand::Move(Place::local(view))))
                }
                Type::Slice { mutable: true, .. } => {
                    let len32 = bc.value(Type::U32, Rvalue::Len(place.clone()), span);
                    let len64 = crate::mir_lower::emit_cast(bc, slime_mir::CastKind::U32ToU64, len32, Type::U64, span);
                    let dst = bc.new_temp(pty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(dst),
                        rvalue: Rvalue::Subslice {
                            place,
                            start: Operand::Const(ConstValue::U64(0)),
                            end: len64,
                            mutable: true,
                        },
                        span,
                    });
                    Some((pty, Operand::Move(Place::local(dst))))
                }
                Type::Array(elem, len) => {
                    let sty = Type::Slice { mutable: true, elem };
                    let dst = bc.new_temp(sty.clone(), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(dst),
                        rvalue: Rvalue::Subslice {
                            place,
                            start: Operand::Const(ConstValue::U64(0)),
                            end: Operand::Const(ConstValue::U64(len as u64)),
                            mutable: true,
                        },
                        span,
                    });
                    Some((sty, Operand::Move(Place::local(dst))))
                }
                _ => None,
            };
            if let Some((ty, op)) = slice_cap {
                if let (Some(shape), Operand::Move(view)) = (shape, &op) {
                    crate::mir_lower::core::types::insert_local_shape(&mut bc.func, view.local, shape);
                }
                captured.retain(|&c| c != hl);
                out_caps.push(EnvCap { hl: Some(hl), ty, op });
            }
        }
    }

    pub(crate) fn parallel_row(
        &mut self, bc: &mut BodyCtx, source: LocalId, index: LocalId, span: MirSpan,
    ) -> LocalId {
        let Type::ColumnsView { fields, elem_type, .. } = bc.func.locals[source.index()].ty.clone() else {
            let elem_place = Place::local(source).index(index);
            let elem_ty = self.place_ty(&bc.func, &elem_place);
            if !self.module.is_type_copy(&elem_ty) {
                let ref_ty = Type::Ref { mutable: false, inner: Box::new(elem_ty) };
                let op = bc.value(ref_ty.clone(), Rvalue::Borrow { mutable: false, place: elem_place }, span);
                let ref_ml = bc.value_local(op, ref_ty, span);
                bc.is_ref_param.insert(ref_ml, true);
                return ref_ml;
            }
            let item = self.read_place_op(&bc.func, elem_place);
            let ty = self.operand_ty(&bc.func, &item);
            return bc.value_local(item, ty, span);
        };
        let elem = self.module.table_types[elem_type.index()].elem_ty.clone();
        let Type::Struct(row) = elem else {
            let invalid = self.unsupported_value(span, "column projections require a record");
            return bc.value_local(invalid, Type::Unit, span);
        };
        let def = &self.module.structs[row.index()];
        let full = fields.len() == def.fields.len();
        if (full && !self.module.is_type_copy(&elem))
            || fields.iter().any(|&i| !self.module.is_type_copy(&def.fields[i as usize].ty))
        {
            let invalid = self.unsupported_value(span, "parallel iteration requires a copyable projection");
            return bc.value_local(invalid, Type::Unit, span);
        }
        let mut inputs = Vec::with_capacity(fields.len());
        for (pos, &field) in fields.iter().enumerate() {
            let ty = def.fields[field as usize].ty.clone();
            let slice = bc.new_temp(Type::Slice { mutable: false, elem: Box::new(ty) }, span);
            bc.emit(Statement::Assign {
                place: Place::local(slice),
                rvalue: Rvalue::ColumnsViewField { view: Place::local(source), field_pos: pos as u32 },
                span,
            });
            inputs.push((field, Operand::Copy(Place::local(slice).index(index))));
        }
        let carrier = if full {
            inputs.sort_unstable_by_key(|(field, _)| *field);
            row
        } else {
            let projected = StructDef {
                id: StructId(0),
                name: format!("__par_row_{}", self.synth_counter),
                fields: fields.iter().map(|&i| def.fields[i as usize].clone()).collect(),
                is_copy: true,
                is_world: false,
                span,
            };
            self.synth_counter += 1;
            let id = self.module.add_struct(projected);
            self.t12.projected_rows.insert(id, fields);
            id
        };
        let local = bc.new_temp(Type::Struct(carrier), span);
        bc.emit(Statement::Assign {
            place: Place::local(local),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(carrier),
                operands: inputs.into_iter().map(|(_, value)| value).collect(),
            },
            span,
        });
        local
    }

    pub(crate) fn emit_par_for_reduce(&mut self, bc: &mut BodyCtx, spec: ParReduceSpec<'_>, span: MirSpan) -> Operand {
        let ParReduceSpec { len_u64, ctx_op, single_u64, env, body, elem_ty, is_float, zero, mode, writes } = spec;
        // The parallel runtime requires an addressable output even when
        // the body has only effects. Pass a private identity through the
        // tree and expose unit to the caller.
        let effects_only = elem_ty == Type::Unit;
        let elem_ty = if effects_only { Type::U32 } else { elem_ty };
        let reduce_op = if is_float { BinOp::FAdd } else { BinOp::WrapAdd };
        let ref_mut_ty = Type::Ref { mutable: true, inner: Box::new(elem_ty.clone()) };
        let ref_ty = Type::Ref { mutable: false, inner: Box::new(elem_ty.clone()) };

        // map_leaf(start: U64, end: U64, out: &mut elem_ty, ctx: U64) -> Unit
        let leaf_name = format!("__par_leaf_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut lf = Function::new(leaf_name, Type::Unit, span);
        let l_start = lf.add_param("start", Type::U64, false, span);
        let l_end = lf.add_param("end", Type::U64, false, span);
        let l_out = lf.add_param("out", ref_mut_ty.clone(), true, span);
        let l_ctx = lf.add_param("ctx", Type::U64, false, span);
        lf.locals[l_start.index()].is_temporary = true;
        lf.locals[l_end.index()].is_temporary = true;
        lf.locals[l_out.index()].is_temporary = true;
        if single_u64.is_none() {
            lf.locals[l_ctx.index()].is_temporary = true;
        }
        let l_entry = lf.add_block();
        lf.entry_block = l_entry;
        let mut lbc = BodyCtx::empty(lf, l_entry);
        lbc.is_ref_param.insert(l_out, true);
        let synth_slot = if let Some(hl) = single_u64 {
            lbc.locals.insert(hl, l_ctx);
            None
        } else if let Some(ref e) = env {
            self.unpack_env(&mut lbc, e, l_ctx, span)
        } else {
            None
        };
        let acc = (!effects_only).then(|| lbc.value_local(Operand::Const(zero.clone()), elem_ty.clone(), span));
        let idx = lbc.value_local(Operand::copy_local(l_start), Type::U64, span);
        let head = lbc.func.add_block();
        let body_bb = lbc.func.add_block();
        let done_bb = lbc.func.add_block();
        lbc.jumps(head);
        lbc.cur_block = head;
        let cond = lbc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(l_end) },
            span,
        );
        lbc.fork(cond, body_bb, done_bb, span);
        lbc.cur_block = body_bb;
        let fork = matches!(mode, ParLeafMode::Fork { .. });
        match mode {
            ParLeafMode::Fork { world, ordinal, retain_world } => {
                let snapshot = lbc.locals[&world];
                let world_ty = lbc.func.locals[snapshot.index()].ty.clone();
                // Clone the immutable environment value inside the loop, once
                // per index. Never mutate the snapshot shared by a whole chunk.
                let local = lbc.func.add_local("__fork_world", world_ty, true, span);
                lbc.emit(Statement::Assign {
                    place: Place::local(local),
                    rvalue: Rvalue::Use(Operand::copy_local(snapshot)),
                    span,
                });
                lbc.locals.insert(world, local);
                let index = lbc.value_local(Operand::copy_local(idx), Type::U64, span);
                lbc.locals.insert(ordinal, index);
                let out = synth_slot.expect("fork output slice");
                let at = self.coerce_u32_index(&mut lbc, Operand::copy_local(idx), span);
                let at = lbc.value_local(at, Type::U32, span);
                let dest = Place::local(out).index(at);
                let ty = self.place_ty(&lbc.func, &dest);
                let result = self.lower_block_coerced(&mut lbc, body, (!retain_world).then_some(&ty));
                if !lbc.terminated {
                    let value = if retain_world { Operand::copy_local(local) }
                        else { result.expect("checked non-unit fork step") };
                    lbc.emit(Statement::Assign { place: dest, rvalue: Rvalue::Use(value), span });
                }
            }
            ParLeafMode::Range { idx_binder, item_binder, binder_ty, lo_source } => {
                let raw_i = match lo_source {
                    LoSource::Const(0) => Operand::copy_local(idx),
                    LoSource::Const(lo) => lbc.value(
                        Type::U64,
                        Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(lo)) },
                        span,
                    ),
                    LoSource::Ctx => lbc.value(
                        Type::U64,
                        Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(l_ctx) },
                        span,
                    ),
                    LoSource::EnvSlot => {
                        let lo_ml = synth_slot.unwrap_or(l_ctx);
                        lbc.value(
                            Type::U64,
                            Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::copy_local(lo_ml) },
                            span,
                        )
                    }
                };
                let cast_i = match binder_ty {
                    Type::I64 => crate::mir_lower::emit_cast(&mut lbc, slime_mir::CastKind::U64ToI64Wrap, raw_i, Type::I64, span),
                    Type::I32 => {
                        let tmp = crate::mir_lower::emit_cast(&mut lbc, slime_mir::CastKind::U64ToI64Wrap, raw_i, Type::I64, span);
                        crate::mir_lower::emit_cast(&mut lbc, slime_mir::CastKind::I64ToI32Trunc, tmp, Type::I32, span)
                    }
                    Type::U32 => crate::mir_lower::emit_cast(&mut lbc, slime_mir::CastKind::U64ToU32Checked, raw_i, Type::U32, span),
                    _ => raw_i,
                };
                let i_ml = lbc.value_local(cast_i, binder_ty, span);
                if let Some(hl) = idx_binder {
                    // Enumeration starts at zero even when the first range value does not.
                    let native = if self.check.pointer_width == crate::mir_lower::PointerWidth::W64 {
                        idx
                    } else {
                        let offset = self.coerce_u32_index(&mut lbc, Operand::copy_local(idx), span);
                        lbc.value_local(offset, Type::U32, span)
                    };
                    lbc.locals.insert(hl, native);
                }
                if let Some(hl) = item_binder {
                    lbc.locals.insert(hl, i_ml);
                }
            }
            ParLeafMode::Seq { idx_binder, item_binder } => {
                let src_ml = synth_slot.unwrap_or(l_ctx);
                let idx32 = crate::mir_lower::emit_cast(&mut lbc, slime_mir::CastKind::U64ToU32Checked, Operand::copy_local(idx), Type::U32, span);
                let idx32_ml = lbc.value_local(idx32, Type::U32, span);
                if let Some(hl) = idx_binder {
                    let native = if self.check.pointer_width == crate::mir_lower::PointerWidth::W64 {
                        lbc.value_local(Operand::copy_local(idx), Type::U64, span)
                    } else {
                        idx32_ml
                    };
                    lbc.locals.insert(hl, native);
                }
                if let Some(hl) = item_binder {
                    let item_ml = self.parallel_row(&mut lbc, src_ml, idx32_ml, span);
                    lbc.locals.insert(hl, item_ml);
                }
            }
        }
        if let Some(acc) = acc {
            let elem_val = self.lower_block_coerced(&mut lbc, body, Some(&elem_ty)).unwrap_or(Operand::Const(zero.clone()));
            let next_acc = lbc.value(
                elem_ty.clone(),
                Rvalue::BinaryOp { op: reduce_op, lhs: Operand::copy_local(acc), rhs: elem_val },
                span,
            );
            lbc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next_acc), span });
        } else if !fork {
            self.lower_block(&mut lbc, body);
        }
        let next_idx = lbc.value(
            Type::U64,
            Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(idx), rhs: Operand::Const(ConstValue::U64(1)) },
            span,
        );
        lbc.emit(Statement::Assign { place: Place::local(idx), rvalue: Rvalue::Use(next_idx), span });
        lbc.jumps(head);
        lbc.cur_block = done_bb;
        lbc.terminated = false;
        lbc.emit(Statement::Assign {
            place: Place::local(l_out).deref(),
            rvalue: Rvalue::Use(acc.map_or_else(|| Operand::Const(zero.clone()), Operand::copy_local)),
            span,
        });
        lbc.func.block_mut(lbc.cur_block).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
        let leaf_fid = self.module.add_function(lbc.func);

        // merge(left: &elem_ty, right: &elem_ty, out: &mut elem_ty, ctx: U64) -> Unit
        let merge_name = format!("__par_merge_{}", self.synth_counter);
        self.synth_counter += 1;
        let mut mf = Function::new(merge_name, Type::Unit, span);
        let m_l = mf.add_param("left", ref_ty.clone(), true, span);
        let m_r = mf.add_param("right", ref_ty, true, span);
        let m_out = mf.add_param("out", ref_mut_ty, true, span);
        let m_ctx = mf.add_param("ctx", Type::U64, false, span);
        mf.locals[m_l.index()].is_temporary = true;
        mf.locals[m_r.index()].is_temporary = true;
        mf.locals[m_out.index()].is_temporary = true;
        mf.locals[m_ctx.index()].is_temporary = true;
        let m_entry = mf.add_block();
        mf.entry_block = m_entry;
        let mut mbc = BodyCtx::empty(mf, m_entry);
        let sum = if effects_only {
            Operand::Const(zero.clone())
        } else {
            let lv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_l).deref())), span);
            let rv = mbc.value(elem_ty.clone(), Rvalue::Use(Operand::Copy(Place::local(m_r).deref())), span);
            mbc.value(elem_ty.clone(), Rvalue::BinaryOp { op: reduce_op, lhs: lv, rhs: rv }, span)
        };
        mbc.emit(Statement::Assign { place: Place::local(m_out).deref(), rvalue: Rvalue::Use(sum), span });
        mbc.func.block_mut(mbc.cur_block).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span });
        let merge_fid = self.module.add_function(mbc.func);

        let par_stub = {
            let mut pf = Function::new(format!("__par_reduce_{}", self.synth_counter), elem_ty.clone(), span);
            self.synth_counter += 1;
            let threads = pf.add_param("threads", Type::U64, false, span);
            let len = pf.add_param("len", Type::U64, false, span);
            let leaf = pf.add_param("leaf", Type::U64, false, span);
            pf.add_param("identity", elem_ty.clone(), false, span);
            let ctx = pf.add_param("ctx", Type::U64, false, span);
            pf.locals[threads.index()].is_temporary = true;
            pf.locals[len.index()].is_temporary = true;
            pf.locals[leaf.index()].is_temporary = true;
            pf.locals[ctx.index()].is_temporary = true;
            let disjoint_writes = env.as_ref().zip(writes).map(|(e, w)| {
                Box::new(slime_mir::ParWriteMeta {
                    env_struct: e.env_sid,
                    write_fields: w.write_fields,
                    index_base: w.index_base,
                    binder_signed_i32: w.binder_signed_i32,
                })
            });
            pf.intrinsic = Some(MirIntrinsic::ParForReduce {
                elem_ty: elem_ty.clone(),
                map_leaf: leaf_fid,
                merge: merge_fid,
                disjoint_writes,
            });
            self.module.add_function(pf)
        };
        let out = self.call_stub(
            bc,
            par_stub,
            vec![
                Operand::Const(ConstValue::U64(0)),
                len_u64,
                Operand::Const(ConstValue::U64(0)),
                Operand::Const(zero),
                ctx_op,
            ],
            elem_ty,
            span,
        );
        if let Some(e) = env {
            self.drop_env(bc, &e, span);
        }
        if effects_only { Operand::Const(ConstValue::Unit) } else { out }
    }
}

fn collect_disjoint_write_targets_block(block: &HirBlock, out: &mut Vec<HirLocal>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Assign { target, value, .. } => {
                if let HirExprKind::Index { base, .. } = &target.kind {
                    if let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind {
                        if !out.contains(lid) {
                            out.push(*lid);
                        }
                    }
                }
                collect_disjoint_write_targets_expr(value, out);
            }
            HirStmtKind::Let { init, else_branch, .. } => {
                collect_disjoint_write_targets_expr(init, out);
                if let Some(eb) = else_branch {
                    collect_disjoint_write_targets_block(eb, out);
                }
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_disjoint_write_targets_expr(expr, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_disjoint_write_targets_expr(tail, out);
    }
}

fn collect_disjoint_write_targets_expr(expr: &HirExpr, out: &mut Vec<HirLocal>) {
    match &expr.kind {
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            collect_disjoint_write_targets_block(b, out);
        }
        HirExprKind::If { cond, then_branch, else_branch } => {
            collect_disjoint_write_targets_expr(cond, out);
            collect_disjoint_write_targets_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_disjoint_write_targets_expr(eb, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_disjoint_write_targets_expr(cond, out);
            collect_disjoint_write_targets_block(body, out);
        }
        HirExprKind::For { iter, body, .. } => {
            collect_disjoint_write_targets_expr(iter, out);
            collect_disjoint_write_targets_block(body, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_disjoint_write_targets_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_disjoint_write_targets_expr(g, out);
                }
                collect_disjoint_write_targets_expr(&arm.body, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_disjoint_write_targets_expr(p, out);
            }
            collect_disjoint_write_targets_block(body, out);
        }
        HirExprKind::ComptimeFor { body, .. } => collect_disjoint_write_targets_block(body, out),
        HirExprKind::When { then_branch, else_branch, .. } => {
            collect_disjoint_write_targets_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_disjoint_write_targets_expr(eb, out);
            }
        }
        HirExprKind::Closure { body, .. }
        | HirExprKind::Unary { expr: body, .. }
        | HirExprKind::Try(body)
        | HirExprKind::Field { base: body, .. }
        | HirExprKind::FieldProject { base: body, .. }
        | HirExprKind::TypeApply { expr: body, .. }
        | HirExprKind::Yield(body)
        | HirExprKind::Return(Some(body))
        | HirExprKind::Break { value: Some(body), .. } => collect_disjoint_write_targets_expr(body, out),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs }
        | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
            collect_disjoint_write_targets_expr(lhs, out);
            collect_disjoint_write_targets_expr(rhs, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_disjoint_write_targets_expr(callee, out);
            for a in args {
                collect_disjoint_write_targets_expr(&a.value, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_disjoint_write_targets_expr(base, out);
            for a in args {
                collect_disjoint_write_targets_expr(&a.value, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_disjoint_write_targets_expr(e, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_disjoint_write_targets_expr(e, out);
            }
            if let Some(r) = rest {
                collect_disjoint_write_targets_expr(r, out);
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_disjoint_write_targets_expr(s, out);
            }
            if let Some(e) = end {
                collect_disjoint_write_targets_expr(e, out);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_disjoint_write_targets_expr(k, out);
                collect_disjoint_write_targets_expr(v, out);
            }
        }
        HirExprKind::Assert { cond, message } => {
            collect_disjoint_write_targets_expr(cond, out);
            if let Some(m) = message {
                collect_disjoint_write_targets_expr(m, out);
            }
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_disjoint_write_targets_expr(inner, out);
                }
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_disjoint_write_targets_expr(&a.value, out);
            }
        }
        HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::EnumShorthand { args: None, .. }
        | HirExprKind::Break { value: None, .. }
        | HirExprKind::Continue { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Error => {}
    }
}
