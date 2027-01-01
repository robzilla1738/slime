use super::super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_for(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        if matches!(self.check.expr_types.get(&iter.id), Some(Ty::Range(_)))
            || matches!(iter.kind, HirExprKind::Range { .. })
        {
            let (s_op, e_op, inclusive) = match &iter.kind {
                HirExprKind::Range { start: Some(s), end: Some(e), inclusive } => {
                    // Wide values use the same two-limb cursor for a literal
                    // and a stored range. Scalar MIR comparison and increment
                    // are not defined for the wide integer representation.
                    if numeric::wide128::is_wide128_ty(self.effective_expr_ty(s).as_ref()).is_some() {
                        return self.stored_range_loop(bc, label, &binders[0].1, iter, body, span);
                    }
                    let start = self.lower_expr(bc, s);
                    let ty = self.operand_ty(&bc.func, &start);
                    let start = bc.value(ty, Rvalue::Use(start), span);
                    (start, self.lower_expr(bc, e), *inclusive)
                }
                HirExprKind::Range { .. } => {
                    self.diagnostics.push(Diagnostic::error("loop ranges require both endpoints")
                        .with_code("E0322").with_primary(iter.span, "missing endpoint"));
                    return Operand::Const(ConstValue::Unit);
                }
                _ => return self.stored_range_loop(bc, label, &binders[0].1, iter, body, span),
            };
            let idx_ty = self.operand_ty(&bc.func, &s_op);
            let idx_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::Use(s_op),
                span,
            });
            let end_local = bc.new_temp(idx_ty.clone(), span);
            bc.emit(Statement::Assign {
                place: Place::local(end_local),
                rvalue: Rvalue::Use(e_op),
                span,
            });

            let head_bb = bc.func.add_block();
            let body_bb = bc.func.add_block();
            let step_bb = bc.func.add_block();
            let exit_bb = bc.func.add_block();

            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
            bc.cur_block = head_bb;
            let compare = |bc: &mut BodyCtx, op| bc.value(Type::Bool, Rvalue::BinaryOp {
                op, lhs: Operand::copy_local(idx_local), rhs: Operand::copy_local(end_local),
            }, span);
            let cond = compare(bc, if inclusive { BinOp::Le } else { BinOp::Lt });
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
                cond,
                then_block: body_bb,
                else_block: exit_bb,
                span,
            });
            bc.cur_block = body_bb;
            bc.terminated = false;
            if let Some((_, pat)) = binders.first() {
                if let HirPatternKind::Binding { local, name, .. } = &pat.kind {
                    let ml = bc.func.add_local(name.clone(), idx_ty.clone(), false, span);
                    bc.locals.insert(*local, ml);
                    bc.emit(Statement::Assign {
                        place: Place::local(ml),
                        rvalue: Rvalue::Use(Operand::Copy(Place::local(idx_local))),
                        span,
                    });
                }
            }
            bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, None));
            let _ = self.lower_block(bc, body);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
            }
            bc.loop_stack.pop();
            bc.cur_block = step_bb;
            // A continue also reaches this block. Stop after the inclusive
            // endpoint before computing its potentially unrepresentable successor.
            if inclusive {
                let last = bc.value(Type::Bool, Rvalue::BinaryOp {
                    op: BinOp::Eq, lhs: Operand::copy_local(idx_local), rhs: Operand::copy_local(end_local),
                }, span);
                let advance = bc.func.add_block();
                bc.func.block_mut(step_bb).set_term(Terminator::Branch {
                    cond: last, then_block: exit_bb, else_block: advance, span,
                });
                bc.cur_block = advance;
            }
            let one = match idx_ty {
                Type::U32 => ConstValue::U32(1),
                Type::I64 => ConstValue::I64(1),
                Type::U64 => ConstValue::U64(1),
                _ => ConstValue::I32(1),
            };
            bc.emit(Statement::Assign {
                place: Place::local(idx_local),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::Copy(Place::local(idx_local)),
                    rhs: Operand::Const(one),
                },
                span,
            });
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
            bc.cur_block = exit_bb;
            bc.terminated = false;
            return Operand::Const(ConstValue::Unit);
        }

        // Proposed generator functions (`fn f(...) -> Iter<T> { ... yield x ... }`).
        if self.try_lower_generator_for(bc, label, iter, binders, body, span) {
            return Operand::Const(ConstValue::Unit);
        }

        // Array / slice / collection iteration: `for item in xs { ... }` or `for item in xs.iter() { ... }`.
        // Adapted/chained iterators (`enumerate`, `zip`, `skip`, `take`, `rev`, `chain`, `flat_map`, etc.)
        // route through `lower_for_iter`; bare `xs.iter()` keeps the direct-place fast path below.
        if matches!(self.check.expr_types.get(&iter.id), Some(Ty::Iter(_)))
            && !matches!(
                &iter.kind,
                HirExprKind::MethodCall { method, args, .. } if method == "iter" && args.is_empty()
            )
        {
            return self.lower_for_iter(bc, label, binders, iter, body, span);
        }
        {
            let iter = match &iter.kind {
                HirExprKind::MethodCall { base, method, args, .. }
                    if method == "iter"
                        && args.is_empty()
                        && matches!(self.check.expr_types.get(&iter.id), Some(Ty::Iter(_))) =>
                {
                    base.as_ref()
                }
                _ => iter,
            };
            let place = self.lower_place(bc, iter).unwrap_or_else(|| {
                let value = self.lower_expr(bc, iter);
                let tmp = bc.new_temp(self.operand_ty(&bc.func, &value), span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(value), span });
                Place::local(tmp)
            });
            let source = match self
                .check
                .expr_types
                .get(&iter.id)
                .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
                .unwrap_or(Ty::Unit)
            {
                Ty::View(inner) | Ty::MutView(inner) => *inner,
                other => other,
            };
            let place = if matches!(self.place_ty(&bc.func, &place), Type::Ref { .. }) {
                place.deref()
            } else {
                place
            };
            let full_place = place.clone();
            let place = if matches!(source, Ty::Map(..) | Ty::Set(_)) { place.field(0) } else { place };
            let pty = self.place_ty(&bc.func, &place);
            match pty {
                Type::Enum(eid) if matches!(&source, Ty::Option(_)) => {
                    let exit = bc.func.add_block();
                    let tag = bc.value(Type::U32, Rvalue::EnumTag(place.clone()), span);
                    bc.compare(tag, BinOp::Eq, Operand::Const(ConstValue::U32(1)), exit, span);
                    let elem = self.module.enums[eid.index()].variants[1].payload[0].clone();
                    if let Some((_, pat)) = binders.first() {
                        self.bind_pattern_mir(bc, place.downcast(1).field(0), &elem, pat, span);
                    }
                    bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit, exit, None));
                    self.lower_block(bc, body);
                    bc.loop_stack.pop();
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(exit));
                    }
                    bc.cur_block = exit;
                    bc.terminated = false;
                }
                Type::Array(elem, _) | Type::Slice { elem, .. } => {
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::Len(place.clone()),
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let mut idx_wb: Option<LoopWriteback> = None;
                    let indexed = binders.len() == 2 && !matches!(elem.as_ref(), Type::Tuple(_));
                    if indexed {
                        let idx = match self.check.pointer_width {
                            PointerWidth::W32 => idx_local,
                            PointerWidth::W64 => {
                                let wide = bc.new_temp(Type::U64, span);
                                let value = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(idx_local), Type::U64, span);
                                bc.emit(Statement::Assign { place: Place::local(wide), rvalue: Rvalue::Use(value), span });
                                wide
                            }
                        };
                        self.bind_pattern_mir(bc, Place::local(idx), &bc.func.locals[idx.index()].ty.clone(), &binders[0].1, span);
                    }
                    let binders = &binders[usize::from(indexed)..];
                    if binders.len() > 1 {
                        if let Type::Tuple(ts) = elem.as_ref() {
                            let row_tmp = bc.new_temp((*elem).clone(), span);
                            bc.emit(Statement::Assign {
                                place: Place::local(row_tmp),
                                rvalue: Rvalue::Use(
                                    self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                ),
                                span,
                            });
                            for (fi, (is_item_mut, pat)) in binders.iter().enumerate() {
                                if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                                    let fty = ts.get(fi).cloned().unwrap_or(Type::Unit);
                                    let ml = bc.func.add_local(
                                        name.clone(),
                                        fty,
                                        *is_item_mut || *is_mut,
                                        span,
                                    );
                                    bc.locals.insert(*local, ml);
                                    let fop = self.read_place_op(
                                        &bc.func,
                                        Place::local(row_tmp).field(fi as u32),
                                    );
                                    bc.emit(Statement::Assign {
                                        place: Place::local(ml),
                                        rvalue: Rvalue::Use(fop),
                                        span,
                                    });
                                }
                            }
                        }
                    } else if let Some((is_item_mut, pat)) = binders.first() {
                        if let HirPatternKind::Binding { local, name, is_mut, .. } = &pat.kind {
                            let is_m = *is_item_mut || *is_mut;
                            if !is_m && !self.module.is_type_copy(&elem) {
                                let ref_ty = Type::Ref {
                                    mutable: false,
                                    inner: Box::new((*elem).clone()),
                                };
                                let ml = bc.func.add_local(name.clone(), ref_ty.clone(), false, span);
                                bc.locals.insert(*local, ml);
                                bc.is_ref_param.insert(ml, true);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Borrow {
                                        mutable: false,
                                        place: place.clone().index(idx_local),
                                    },
                                    span,
                                });
                            } else {
                                let ml = bc.func.add_local(name.clone(), (*elem).clone(), is_m, span);
                                bc.locals.insert(*local, ml);
                                bc.emit(Statement::Assign {
                                    place: Place::local(ml),
                                    rvalue: Rvalue::Use(
                                        self.read_place_op(&bc.func, place.clone().index(idx_local)),
                                    ),
                                    span,
                                });
                                if is_m {
                                    idx_wb = Some(LoopWriteback::Index {
                                        target: place,
                                        idx: idx_local,
                                        row: ml,
                                    });
                                }
                            }
                        }
                    }
                    bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, idx_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = idx_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                Type::Table(etid) => {
                    let elem = self.module.table_types[etid.index()].elem_ty.clone();
                    // Ordered maps and sets walk the sparse logical order, then
                    // bind the corresponding dense row for reads and writeback.
                    let order = matches!(source, Ty::Map(..) | Ty::Set(_))
                        .then(|| self.buffer_view(bc, full_place.clone().field(1), false, span));
                    let len_local = if let Some(slots) = order {
                        collections::order_tail(bc, slots, span)
                    } else {
                        let len = bc.new_temp(Type::U32, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(len),
                            rvalue: Rvalue::TableLen { table: place.clone() },
                            span,
                        });
                        len
                    };
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let advance = order.map(|_| bc.func.add_block()).unwrap_or(step_bb);
                    let row_index = match order {
                        Some(slots) => collections::next_ordered_row(bc, slots, idx_local, advance, span),
                        None => idx_local,
                    };
                    let tbl_wb = if matches!(source, Ty::Map(..) | Ty::Set(_) | Ty::String | Ty::VecList(_)) {
                        self.bind_collection_row(bc, full_place, row_index, binders, &source, span)
                    } else {
                        let (_, tid) = self.ensure_table_type(elem.clone());
                        if let Some((_, id_pat)) = binders.first() {
                            if let HirPatternKind::Binding { local, name, .. } = &id_pat.kind {
                                let hl = bc.func.add_local(name.clone(), Type::Handle(tid), false, span);
                                bc.locals.insert(*local, hl);
                                bc.emit(Statement::Assign {
                                    place: Place::local(hl),
                                    rvalue: Rvalue::TableHandleAt {
                                        table: place.clone(),
                                        dense_index: Operand::Copy(Place::local(idx_local)),
                                    },
                                    span,
                                });
                            }
                        }
                        let mut tbl_wb: Option<LoopWriteback> = None;
                        if let Some((is_row_mut, row_pat)) = binders.get(1) {
                            if let HirPatternKind::Binding { local, name, .. } = &row_pat.kind {
                                let rl = bc.func.add_local(name.clone(), elem.clone(), *is_row_mut, span);
                                bc.locals.insert(*local, rl);
                                bc.emit(Statement::Assign {
                                    place: Place::local(rl),
                                    rvalue: Rvalue::TableGetAt {
                                        table: place.clone(),
                                        dense_index: Operand::Copy(Place::local(idx_local)),
                                    },
                                    span,
                                });
                                if *is_row_mut {
                                    tbl_wb = Some(LoopWriteback::Table {
                                        table: place,
                                        idx: idx_local,
                                        row: rl,
                                    });
                                }
                            }
                        }
                        tbl_wb
                    };
                    bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, tbl_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = tbl_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    if advance != step_bb {
                        bc.jumps(advance);
                        bc.cur_block = advance;
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.jumps(head_bb);
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                Type::Columns(etid) => {
                    let elem = self.module.table_types[etid.index()].elem_ty.clone();
                    let len_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(len_local),
                        rvalue: Rvalue::ColumnsLen { columns: place.clone() },
                        span,
                    });
                    let idx_local = bc.new_temp(Type::U32, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                        span,
                    });
                    let head_bb = bc.func.add_block();
                    let body_bb = bc.func.add_block();
                    let step_bb = bc.func.add_block();
                    let exit_bb = bc.func.add_block();
                    bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = head_bb;
                    let cond = bc.new_temp(Type::Bool, span);
                    bc.emit(Statement::Assign {
                        place: Place::local(cond),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Copy(Place::local(len_local)),
                        },
                        span,
                    });
                    bc.func.block_mut(head_bb).set_term(Terminator::Branch {
                        cond: Operand::Copy(Place::local(cond)),
                        then_block: body_bb,
                        else_block: exit_bb,
                        span,
                    });
                    bc.cur_block = body_bb;
                    bc.terminated = false;
                    let row_slot = if binders.len() == 2 {
                        if let Some((_, idx_pat)) = binders.first() {
                            if let HirPatternKind::Binding { local, name, .. } = &idx_pat.kind {
                                let il_ty = match self.check.pointer_width {
                                    PointerWidth::W32 => Type::U32,
                                    PointerWidth::W64 => Type::U64,
                                };
                                let il = bc.func.add_local(name.clone(), il_ty, false, span);
                                bc.locals.insert(*local, il);
                                let val = match self.check.pointer_width {
                                    PointerWidth::W32 => Operand::Copy(Place::local(idx_local)),
                                    PointerWidth::W64 => emit_cast(
                                        bc,
                                        CastKind::U32ToU64,
                                        Operand::Copy(Place::local(idx_local)),
                                        Type::U64,
                                        span,
                                    ),
                                };
                                bc.emit(Statement::Assign {
                                    place: Place::local(il),
                                    rvalue: Rvalue::Use(val),
                                    span,
                                });
                            }
                        }
                        binders.get(1)
                    } else {
                        binders.first()
                    };
                    let mut col_wb: Option<LoopWriteback> = None;
                    if let Some((is_row_mut, row_pat)) = row_slot {
                        if let HirPatternKind::Binding { local, name, .. } = &row_pat.kind {
                            let rl = bc.func.add_local(name.clone(), elem.clone(), *is_row_mut, span);
                            bc.locals.insert(*local, rl);
                            bc.emit(Statement::Assign {
                                place: Place::local(rl),
                                rvalue: Rvalue::ColumnsGetAt {
                                    columns: place.clone(),
                                    index: Operand::Copy(Place::local(idx_local)),
                                },
                                span,
                            });
                            if *is_row_mut {
                                col_wb = Some(LoopWriteback::Columns {
                                    columns: place,
                                    idx: idx_local,
                                    row: rl,
                                });
                            }
                        }
                    }
                    bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, col_wb.clone()));
                    let _ = self.lower_block(bc, body);
                    if !bc.terminated {
                        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(step_bb));
                    }
                    bc.loop_stack.pop();
                    bc.cur_block = step_bb;
                    if let Some(ref w) = col_wb {
                        self.emit_loop_writeback(bc, w, span);
                    }
                    bc.emit(Statement::Assign {
                        place: Place::local(idx_local),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedAdd,
                            lhs: Operand::Copy(Place::local(idx_local)),
                            rhs: Operand::Const(ConstValue::U32(1)),
                        },
                        span,
                    });
                    bc.func.block_mut(step_bb).set_term(Terminator::Goto(head_bb));
                    bc.cur_block = exit_bb;
                    bc.terminated = false;
                }
                _ => {
                    if let Ty::Named(did, recv_args) = &source {
                        if self.try_lower_user_iter_for(bc, label, *did, recv_args, place, binders, body, span) {
                            return Operand::Const(ConstValue::Unit);
                        }
                    }
                    self.diagnostics.push(Diagnostic::error("cannot iterate over this value")
                        .with_code("E0322").with_primary(iter.span, "expected a range, array, slice or table"));
                }
            }
        }
        Operand::Const(ConstValue::Unit)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_lower_user_iter_for(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        did: DefId,
        recv_args: &[Ty],
        init_place: Place,
        binders: &[(bool, HirPattern)],
        body: &HirBlock,
        span: MirSpan,
    ) -> bool {
        let mid = self
            .hir
            .all_trait_impl_methods
            .get(&(did, "next".to_owned()))
            .and_then(|cands| {
                cands
                    .iter()
                    .find(|c| {
                        self.hir
                            .traits
                            .get(&c.trait_id)
                            .is_some_and(|t| matches!(t.name.as_str(), "Iterator" | "LendingIterator"))
                    })
                    .map(|c| c.fn_id)
            })
            .or_else(|| self.hir.inherent_methods.get(&(did, "next".to_owned())).copied());
        let Some(mid) = mid else { return false };
        let Some(hfn) = self.hir.fns.get(&mid).cloned() else { return false };
        if hfn.params.len() != 1 || !hfn.params[0].is_self || hfn.body.is_none() {
            return false;
        }
        let Some(ret_hir) = hfn.ret.as_ref() else { return false };
        let ret_chk = slime_check::ty::subst_ty(&slime_check::resolve_hir_type(self.hir, ret_hir), recv_args);
        let Ty::Option(elem_chk) = ret_chk else { return false };
        let elem_ty = self.lower_checked_ty(&elem_chk);
        let it_ty = self.place_ty(&bc.func, &init_place);
        let self_is_mut = hfn.params[0].mode == ParamMode::Mut;
        let self_is_ref = self_is_mut || (hfn.params[0].mode == ParamMode::Read && !self.module.is_type_copy(&it_ty));
        let self_param_ty = if self_is_ref {
            Type::Ref {
                mutable: self_is_mut,
                inner: Box::new(it_ty.clone()),
            }
        } else {
            it_ty.clone()
        };
        let opt_eid = self.ensure_option_enum(elem_ty.clone());
        let opt_ty = Type::Enum(opt_eid);
        let next_fid = if let Some(fid) = self.lookup_func(&mid) {
            fid
        } else {
            let targs = if hfn.generics.is_empty() {
                Vec::new()
            } else {
                let mut v = recv_args.to_vec();
                v.resize(hfn.generics.len(), Ty::Error);
                v
            };
            self.monomorphize_fn(&hfn, std::slice::from_ref(&self_param_ty), opt_ty.clone(), &[], targs, false)
        };
        let mut it_val = self.read_place_op(&bc.func, init_place);
        if let Type::Ref { .. } = self.operand_ty(&bc.func, &it_val) {
            let tmp = bc.value_local(it_val, it_ty.clone(), span);
            it_val = self.read_place_op(&bc.func, Place::local(tmp));
        }
        let it_needs_drop = self.module.type_needs_drop(&it_ty);
        let it_ml = bc.func.add_local("__user_iter".to_owned(), it_ty, true, span);
        bc.emit(Statement::Assign {
            place: Place::local(it_ml),
            rvalue: Rvalue::Use(it_val),
            span,
        });
        if it_needs_drop {
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.push(it_ml);
            }
        }
        let indexed_user = binders.len() == 2 && !matches!(&elem_ty, Type::Tuple(_));
        let user_idx_ml = if indexed_user {
            let idx_ty = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
            let zero = if idx_ty == Type::U64 {
                ConstValue::U64(0)
            } else {
                ConstValue::U32(0)
            };
            Some((
                bc.value_local(Operand::Const(zero), idx_ty.clone(), span),
                idx_ty,
            ))
        } else {
            None
        };
        let head_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let step_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.jumps(head_bb);
        bc.cur_block = head_bb;
        bc.terminated = false;
        let recv_op = if self_is_ref {
            let tmp = bc.new_temp(self_param_ty, span);
            bc.emit(Statement::Assign {
                place: Place::local(tmp),
                rvalue: Rvalue::Borrow {
                    mutable: self_is_mut,
                    place: Place::local(it_ml),
                },
                span,
            });
            if self_is_mut {
                Operand::Move(Place::local(tmp))
            } else {
                Operand::Copy(Place::local(tmp))
            }
        } else {
            self.read_place_op(&bc.func, Place::local(it_ml))
        };
        let opt_op = self.emit_direct_call(bc, next_fid, vec![recv_op], span);
        let opt_ml = bc.value_local(opt_op, opt_ty, span);
        let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(opt_ml)), span);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::SwitchInt {
            discr: tag,
            targets: vec![(1u64, body_bb)],
            otherwise: exit_bb,
            span,
        });
        bc.cur_block = body_bb;
        bc.terminated = false;
        let saved_locals = bc.locals.clone();
        let payload_place = Place::local(opt_ml).downcast(1).field(0);
        if binders.len() == 1 {
            self.bind_pattern_mir(bc, payload_place, &elem_ty, &binders[0].1, span);
        } else if let Type::Tuple(ts) = &elem_ty {
            let row = bc.value_local(self.read_place_op(&bc.func, payload_place), elem_ty.clone(), span);
            for (fi, ((_, pat), fty)) in binders.iter().zip(ts.iter()).enumerate() {
                self.bind_pattern_mir(bc, Place::local(row).field(fi as u32), fty, pat, span);
            }
        } else if let Some((idx_ml, _)) = &user_idx_ml {
            let idx_ty = self.place_ty(&bc.func, &Place::local(*idx_ml));
            self.bind_pattern_mir(bc, Place::local(*idx_ml), &idx_ty, &binders[0].1, span);
            self.bind_pattern_mir(bc, payload_place, &elem_ty, &binders[1].1, span);
        }
        bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit_bb, step_bb, None));
        let _ = self.lower_block(bc, body);
        bc.loop_stack.pop();
        if !bc.terminated {
            bc.jumps(step_bb);
        }
        bc.locals = saved_locals;
        bc.cur_block = step_bb;
        bc.terminated = false;
        if let Some((idx_ml, idx_ty)) = user_idx_ml {
            let one = if idx_ty == Type::U64 {
                ConstValue::U64(1)
            } else {
                ConstValue::U32(1)
            };
            let next_i = bc.value(
                idx_ty,
                Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::copy_local(idx_ml),
                    rhs: Operand::Const(one),
                },
                span,
            );
            bc.emit(Statement::Assign {
                place: Place::local(idx_ml),
                rvalue: Rvalue::Use(next_i),
                span,
            });
        }
        bc.jumps(head_bb);
        bc.cur_block = exit_bb;
        bc.terminated = false;
        if it_needs_drop {
            bc.emit(Statement::Drop { place: Place::local(it_ml), span });
            if let Some(scope) = bc.owned_scopes.last_mut() {
                scope.retain(|&l| l != it_ml);
            }
        }
        true
    }
}
