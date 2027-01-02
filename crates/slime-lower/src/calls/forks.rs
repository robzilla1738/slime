use super::*;

impl<'a> MirLowerCtx<'a> {
    pub(super) fn lower_forks_call(
        &mut self,
        bc: &mut BodyCtx,
        call_hir_id: HirId,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Operand {
        let (Some(start_arg), Some(count_arg), Some(body_arg)) =
            (args.first(), args.get(1), args.get(2))
        else {
            return self.unsupported_value(span, "`forks` expects (start, count) |mut world, i| { ... }");
        };
        let HirExprKind::Closure { params, body, .. } = &body_arg.value.kind else {
            return self.unsupported_value(span, "`forks` expects step closure");
        };
        if params.len() != 2 {
            return self.unsupported_value(span, "`forks` expects two closure parameters");
        }
        let elem_chk = match self.check.expr_types.get(&call_hir_id).cloned() {
            Some(Ty::VecList(inner)) => slime_check::ty::subst_ty(&inner, &self.type_args),
            _ => return self.unsupported_value(span, "`forks` missing Vec return type"),
        };
        let start_op = self.lower_expr(bc, &start_arg.value);
        let world_ty = self.operand_ty(&bc.func, &start_op);
        let start_local = bc.new_temp(world_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(start_local),
            rvalue: Rvalue::Use(start_op),
            span,
        });

        let count_raw = self.lower_expr(bc, &count_arg.value);
        let count_ty = self.operand_ty(&bc.func, &count_raw);
        let count_u64 = match count_ty {
            Type::U64 => count_raw,
            Type::U32 => emit_cast(bc, CastKind::U32ToU64, count_raw, Type::U64, span),
            Type::I64 => emit_cast(bc, CastKind::I64ToU64Checked, count_raw, Type::U64, span),
            Type::I32 => {
                let wide = emit_cast(bc, CastKind::I32ToI64, count_raw, Type::I64, span);
                emit_cast(bc, CastKind::I64ToU64Checked, wide, Type::U64, span)
            }
            _ => return self.unsupported_value(span, "`forks` count must be an integer"),
        };
        let count_local = bc.new_temp(Type::U64, span);
        bc.emit(Statement::Assign {
            place: Place::local(count_local),
            rvalue: Rvalue::Use(count_u64),
            span,
        });
        let cap_u32 = emit_cast(
            bc,
            CastKind::U64ToU32Checked,
            Operand::Copy(Place::local(count_local)),
            Type::U32,
            span,
        );
        let (etid, tid) = self.buffer_type(&Ty::VecList(Box::new(elem_chk.clone())));
        let out_local = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign {
            place: Place::local(out_local),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: cap_u32,
            },
            span,
        });

        // Workers receive a frozen-length output slice. Owned or borrowed
        // results still require ordered insertion with full owner tracking.
        if let Some(map) = self.prepare_fork_map(bc, &body_arg.value, start_local, &elem_chk, span) {
            self.emit_fork_map(bc, map, out_local, count_local, tid, span);
            return Operand::Move(Place::local(out_local));
        }

        let idx_local = bc.func.add_local("__fork_idx", Type::U64, true, span);
        bc.emit(Statement::Assign {
            place: Place::local(idx_local),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))),
            span,
        });

        let hdr_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Goto(hdr_bb));

        bc.cur_block = hdr_bb;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::Copy(Place::local(idx_local)),
                rhs: Operand::Copy(Place::local(count_local)),
            },
            span,
        );
        bc.func.block_mut(hdr_bb).set_term(Terminator::Branch {
            cond,
            then_block: body_bb,
            else_block: done_bb,
            span,
        });

        bc.cur_block = body_bb;
        let world_local = bc.func.add_local("__fork_world", world_ty, true, span);
        bc.emit(Statement::Assign {
            place: Place::local(world_local),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(start_local))),
            span,
        });
        let iter_idx_local = bc.func.add_local("__fork_i", Type::U64, false, span);
        bc.emit(Statement::Assign {
            place: Place::local(iter_idx_local),
            rvalue: Rvalue::Use(Operand::Copy(Place::local(idx_local))),
            span,
        });
        let saved_p0 = if let slime_hir::HirPatternKind::Binding { local, .. } = &params[0].1.kind {
            bc.locals.insert(*local, world_local)
        } else {
            None
        };
        let saved_p1 = if let slime_hir::HirPatternKind::Binding { local, .. } = &params[1].1.kind {
            bc.locals.insert(*local, iter_idx_local)
        } else {
            None
        };
        let body_res = self.lower_expr(bc, body);
        if let slime_hir::HirPatternKind::Binding { local, .. } = &params[0].1.kind {
            if let Some(prev) = saved_p0 {
                bc.locals.insert(*local, prev);
            } else {
                bc.locals.remove(local);
            }
        }
        if let slime_hir::HirPatternKind::Binding { local, .. } = &params[1].1.kind {
            if let Some(prev) = saved_p1 {
                bc.locals.insert(*local, prev);
            } else {
                bc.locals.remove(local);
            }
        }
        let body_is_unit = matches!(
            self.check.expr_types.get(&body.id),
            Some(Ty::Unit) | None
        );
        let elem_val = if body_is_unit {
            Operand::Copy(Place::local(world_local))
        } else {
            body_res
        };
        let _ = bc.value(
            Type::Handle(tid),
            Rvalue::TableInsert {
                table: Place::local(out_local),
                value: elem_val,
            },
            span,
        );
        let next_idx = bc.value(
            Type::U64,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::Copy(Place::local(idx_local)),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(idx_local),
            rvalue: Rvalue::Use(next_idx),
            span,
        });
        if !bc.terminated {
            bc.func
                .block_mut(bc.cur_block)
                .set_term(Terminator::Goto(hdr_bb));
        }
        bc.terminated = false;
        bc.cur_block = done_bb;
        Operand::Move(Place::local(out_local))
    }
}
