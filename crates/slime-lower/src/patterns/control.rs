use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_while_expr(
        &mut self,
        bc: &mut BodyCtx,
        cond: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let head_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
        bc.cur_block = head_bb;
        let c_op = self.lower_expr(bc, cond);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: c_op,
            then_block: body_bb,
            else_block: exit_bb,
            span,
        });
        bc.loop_stack.push(LoopFrame::new(exit_bb, head_bb, None));
        bc.cur_block = body_bb;
        bc.terminated = false;
        let _ = self.lower_block(bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(head_bb));
        }
        bc.loop_stack.pop();
        bc.cur_block = exit_bb;
        bc.terminated = false;
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_loop_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let body_bb = bc.func.add_block();
        let exit_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
        let ty = self.check.expr_types.get(&expr.id).cloned().unwrap_or(Ty::Unit);
        let result_ty = self.lower_checked_ty(&ty);
        let result = (result_ty != Type::Unit).then(|| bc.new_temp(result_ty, span));
        bc.loop_stack.push(LoopFrame { exit: exit_bb, resume: body_bb, writeback: None, result });
        bc.cur_block = body_bb;
        bc.terminated = false;
        let _ = self.lower_block(bc, body);
        if !bc.terminated {
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(body_bb));
        }
        bc.loop_stack.pop();
        bc.cur_block = exit_bb;
        bc.terminated = matches!(ty, Ty::Never);
        result.map(|local| self.read_place_op(&bc.func, Place::local(local)))
            .unwrap_or(Operand::Const(ConstValue::Unit))
    }

    pub(crate) fn lower_break_expr(
        &mut self,
        bc: &mut BodyCtx,
        value: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        if let Some(frame) = bc.loop_stack.last().cloned() {
            if let Some(expr) = value {
                let operand = self.lower_expr(bc, expr);
                if bc.terminated { return Operand::Const(ConstValue::Unit); }
                if let Some(result) = frame.result {
                    bc.emit(Statement::Assign {
                        place: Place::local(result), rvalue: Rvalue::Use(operand), span,
                    });
                }
            }
            let exit_bb = frame.exit;
            if let Some(ref w) = frame.writeback {
                self.emit_loop_writeback(bc, w, span);
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(exit_bb));
            bc.terminated = true;
        }
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_return_expr(
        &mut self,
        bc: &mut BodyCtx,
        val: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        let ret_ty = bc.func.ret_ty.clone();
        let v = val
            .map(|e| {
                let op = if ret_ty == Type::Unit {
                    let _ = self.lower_expr(bc, e);
                    Operand::Const(ConstValue::Unit)
                } else {
                    self.lower_expr_coerced(bc, e, &ret_ty, span)
                };
                t10::mark_moved_expr(bc, e);
                op
            })
            .unwrap_or(Operand::Const(if bc.task_worker {
                ConstValue::I32(0)
            } else {
                ConstValue::Unit
            }));
        let wbs: Vec<LoopWriteback> = bc
            .loop_stack
            .iter()
            .rev()
            .filter_map(|frame| frame.writeback.clone())
            .collect();
        for w in &wbs {
            self.emit_loop_writeback(bc, w, span);
        }
        self.emit_all_owned_drops(bc, span);
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
            value: v,
            span,
        });
        bc.terminated = true;
        Operand::Const(ConstValue::Unit)
    }

    pub(crate) fn lower_short_circuit(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        span: MirSpan,
    ) -> Operand {
        // Thread each operand to its true and false destinations. A chain of
        // mixed && and || needs one result and no recursive lower_expr frames
        // for the operators themselves (notably the editor's keyword list).
        let result = bc.new_temp(Type::Bool, span);
        let yes = bc.func.add_block();
        let no = bc.func.add_block();
        let join = bc.func.add_block();
        let mut pending = vec![(expr, bc.cur_block, yes, no)];
        while let Some((node, entry, on_true, on_false)) = pending.pop() {
            if let HirExprKind::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), lhs, rhs } = &node.kind {
                // A projected row can replace the entire expression.
                if !bc.row_overrides.contains_key(&node.id) {
                    let next = bc.func.add_block();
                    pending.push((rhs.as_ref(), next, on_true, on_false));
                    let (pass, fail) = if *op == BinaryOp::And {
                        (next, on_false)
                    } else {
                        (on_true, next)
                    };
                    pending.push((lhs.as_ref(), entry, pass, fail));
                    continue;
                }
            }
            bc.cur_block = entry;
            bc.terminated = false;
            let cond = self.lower_expr(bc, node);
            if !bc.terminated {
                bc.fork(cond, on_true, on_false, Self::mir_span(node.span));
            }
        }

        bc.terminated = false;
        for (block, value) in [(yes, true), (no, false)] {
            bc.cur_block = block;
            bc.emit(Statement::Assign {
                place: Place::local(result),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(value))),
                span,
            });
            bc.jumps(join);
        }
        bc.cur_block = join;
        Operand::copy_local(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lower_if_expr(
        &mut self,
        bc: &mut BodyCtx,
        expr_id: HirId,
        cond: &HirExpr,
        then_branch: &HirBlock,
        else_branch: Option<&HirExpr>,
        expected_ty: Option<&Type>,
        span: MirSpan,
    ) -> Operand {
        let c_op = self.lower_expr(bc, cond);
        let out_ty = expected_ty.cloned().unwrap_or_else(|| {
            self.check
                .expr_types
                .get(&expr_id)
                .map(|t| self.lower_checked_ty(t))
                .unwrap_or(Type::Unit)
        });
        let out = (out_ty != Type::Unit).then(|| bc.new_temp(out_ty.clone(), span));
        let then_bb = bc.func.add_block();
        let else_bb = bc.func.add_block();
        let join_bb = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
            cond: c_op,
            then_block: then_bb,
            else_block: else_bb,
            span,
        });

        let pre_moved = bc.moved_owned.clone();
        bc.cur_block = then_bb;
        bc.terminated = false;
        let tv = self.lower_block_coerced(bc, then_branch, (out_ty != Type::Unit).then_some(&out_ty));
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, tv) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let then_open = !bc.terminated;
        let then_moved = std::mem::replace(&mut bc.moved_owned, pre_moved);

        bc.cur_block = else_bb;
        bc.terminated = false;
        let ev = else_branch.map(|e| {
            if out_ty != Type::Unit {
                self.lower_expr_coerced(bc, e, &out_ty, span)
            } else {
                self.lower_expr(bc, e)
            }
        });
        if !bc.terminated {
            if let (Some(ol), Some(op)) = (out, ev) {
                let op = self.shared_slice_operand(bc, op, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(ol),
                    rvalue: Rvalue::Use(op),
                    span,
                });
            }
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Goto(join_bb));
        }
        let else_open = !bc.terminated;
        let else_moved = std::mem::take(&mut bc.moved_owned);
        t10::merge_moved_branches(bc, then_moved, !then_open, else_moved, !else_open);

        bc.cur_block = join_bb;
        bc.terminated = !(then_open || else_open);
        if let Some(ol) = out {
            self.read_place_op(&bc.func, Place::local(ol))
        } else {
            Operand::Const(ConstValue::Unit)
        }
    }
}
