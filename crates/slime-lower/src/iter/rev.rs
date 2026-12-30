//! Zero-allocation reverse iterator stream fusion (`xs.iter()...rev()`).
//!
//! Commutes `rev()` directly through `filter`, `map`, `chain`, `zip`, `flat_map`,
//! `take`, `skip`, `enumerate`, and double `rev()`, and uses a pure zero-allocation
//! counting/index pass for `filter(...).{take,skip,enumerate}.rev()` so no heap
//! buffer is allocated for reversible pipelines.

use slime_check::{PointerWidth, Ty};
use slime_hir::{HirExpr, HirExprKind};
use slime_mir::{
    AggregateKind, BinOp, BlockId, ConstValue, LocalId, Operand, Place, Rvalue, Span as MirSpan,
    Statement, Type,
};

use super::{BodyCtx, MirLowerCtx, YieldFn};

fn is_pure_iter_closure(expr: &HirExpr) -> bool {
    let HirExprKind::Closure { params, body, .. } = &expr.kind else {
        return false;
    };
    let mut bound = Vec::new();
    for (_, p, _) in params {
        crate::mir_lower::collect_pattern_locals(p, &mut bound);
    }
    let mut mut_caps = Vec::new();
    crate::mir_lower::collect_mut_free_locals_expr(body, &bound, &mut mut_caps);
    if !mut_caps.is_empty() {
        return false;
    }
    !expr_has_call_or_assign(body)
}

fn expr_has_call_or_assign(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Call { .. } | HirExprKind::MethodCall { .. } | HirExprKind::Closure { .. } => {
            true
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => expr_has_call_or_assign(e),
        HirExprKind::Binary { lhs, rhs, .. } | HirExprKind::Index { base: lhs, index: rhs } => {
            expr_has_call_or_assign(lhs) || expr_has_call_or_assign(rhs)
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_has_call_or_assign),
        HirExprKind::If { cond, then_branch, else_branch } => {
            expr_has_call_or_assign(cond)
                || block_has_call_or_assign(then_branch)
                || else_branch.as_deref().is_some_and(expr_has_call_or_assign)
        }
        HirExprKind::Block(b) => block_has_call_or_assign(b),
        HirExprKind::Match { scrutinee, arms } => {
            expr_has_call_or_assign(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_has_call_or_assign)
                        || expr_has_call_or_assign(&a.body)
                })
        }
        _ => false,
    }
}

fn block_has_call_or_assign(block: &slime_hir::HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        slime_hir::HirStmtKind::Assign { .. }
        | slime_hir::HirStmtKind::Defer { .. }
        | slime_hir::HirStmtKind::ErrDefer { .. } => true,
        slime_hir::HirStmtKind::Let { init, else_branch, .. } => {
            expr_has_call_or_assign(init) || else_branch.as_deref().is_some_and(block_has_call_or_assign)
        }
        slime_hir::HirStmtKind::Expr { expr, .. } => expr_has_call_or_assign(expr),
        _ => false,
    }) || block.tail.as_deref().is_some_and(expr_has_call_or_assign)
}

impl<'a> MirLowerCtx<'a> {
    /// Attempts to emit `expr` in reverse order with zero heap allocations.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_emit_rev_stream(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        stage_exit_bb: BlockId,
        outer_exit_bb: BlockId,
        borrow_non_copy: bool,
        live_drops: &mut Vec<LocalId>,
        span: MirSpan,
        yield_item: &mut YieldFn<'_, 'a>,
    ) -> bool {
        let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind else {
            return false;
        };
        match method.as_str() {
            "iter" if args.is_empty() => {
                let Some((storage, len_op, elem_ty, elem_chk)) = self.iter_seq_source(bc, base, span) else {
                    return false;
                };
                self.emit_direct_seq_loop(
                    bc,
                    storage,
                    len_op,
                    &elem_ty,
                    &elem_chk,
                    true,
                    borrow_non_copy,
                    stage_exit_bb,
                    outer_exit_bb,
                    live_drops,
                    span,
                    yield_item,
                );
                true
            }
            "rev" if args.is_empty() => {
                // Double `.rev().rev()` cancels directly to forward iteration.
                self.emit_iter_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    yield_item,
                )
            }
            "filter" if args.len() == 1 => {
                let pred = &args[0].value;
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let (pred_arg, forward) = if matches!(ty, Type::Ref { .. }) || this.module.is_type_copy(ty) {
                            (val.clone(), val)
                        } else {
                            let val_ml = bc.value_local(val, ty.clone(), span);
                            let arg = this.clone_place(bc, Place::local(val_ml), ty, span);
                            (arg, Operand::move_local(val_ml))
                        };
                        let Some(keep) = this.eval_iter_closure(bc, pred, pred_arg, ty, span) else {
                            return;
                        };
                        let pass_bb = bc.func.add_block();
                        bc.fork(keep, pass_bb, step_bb, span);
                        bc.cur_block = pass_bb;
                        yield_item(this, bc, forward, ty, chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "map" if args.len() == 1 => {
                let mapper = &args[0].value;
                let out_elem_chk = match self.check.expr_types.get(&expr.id) {
                    Some(Ty::Iter(e)) => slime_check::ty::subst_ty(e, &self.type_args),
                    _ => return false,
                };
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, _chk, step_bb, exit_bb, drops| {
                        let Some(mapped) = this.eval_iter_closure(bc, mapper, val, ty, span) else {
                            return;
                        };
                        let mapped_ty = this.operand_ty(&bc.func, &mapped);
                        yield_item(this, bc, mapped, &mapped_ty, &out_elem_chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "chain" if args.len() == 1 => {
                // Reversing `a.chain(b)` runs `b.rev()` then `a.rev()`.
                let first_rev_bb = bc.func.add_block();
                if !self.try_emit_rev_stream(
                    bc,
                    &args[0].value,
                    first_rev_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    yield_item,
                ) {
                    return false;
                }
                bc.cur_block = first_rev_bb;
                bc.terminated = false;
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    yield_item,
                )
            }
            "zip" if args.len() == 1 => {
                // Fast zero-alloc reverse for `seq.iter().zip(seq.iter()).rev()`.
                let (HirExprKind::MethodCall { base: src_a, method: ma, args: aa, .. },
                     HirExprKind::MethodCall { base: src_b, method: mb, args: ab, .. }) =
                    (&base.kind, &args[0].value.kind)
                else {
                    return false;
                };
                if ma != "iter" || !aa.is_empty() || mb != "iter" || !ab.is_empty() {
                    return false;
                }
                let Some((sa, len_a, ty_a, chk_a)) = self.iter_seq_source(bc, src_a, span) else {
                    return false;
                };
                let Some((sb, len_b, ty_b, chk_b)) = self.iter_seq_source(bc, src_b, span) else {
                    return false;
                };
                let a_lt_b = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs: len_a.clone(), rhs: len_b.clone() },
                    span,
                );
                let min_len = bc.select_operand(Type::U32, a_lt_b, span, |_| len_a, |_| len_b);
                let min_ml = bc.value_local(min_len, Type::U32, span);
                let i_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let step = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(i_ml),
                        rhs: Operand::copy_local(min_ml),
                    },
                    span,
                );
                bc.fork(cond, body, stage_exit_bb, span);
                bc.cur_block = body;
                let max_i = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapSub,
                        lhs: Operand::copy_local(min_ml),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                let idx_op = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::WrapSub,
                        lhs: max_i,
                        rhs: Operand::copy_local(i_ml),
                    },
                    span,
                );
                let idx_local = bc.value_local(idx_op, Type::U32, span);
                let va = self.clone_place(bc, Place::local(sa).index(idx_local), &ty_a, span);
                let vb = self.clone_place(bc, Place::local(sb).index(idx_local), &ty_b, span);
                let pair_ty = Type::Tuple(vec![ty_a, ty_b]);
                let pair_chk = Ty::Tuple(vec![chk_a, chk_b]);
                let pair = bc.new_temp(pair_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(pair),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![va, vb] },
                    span,
                });
                let pair_op = self.read_place_op(&bc.func, Place::local(pair));
                yield_item(self, bc, pair_op, &pair_ty, &pair_chk, step, outer_exit_bb, live_drops);
                bc.cur_block = step;
                let next_i = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(i_ml),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(i_ml),
                    rvalue: Rvalue::Use(next_i),
                    span,
                });
                bc.jumps(head);
                true
            }
            "take" if args.len() == 1 => {
                // Direct slice reversal when base is a bare `seq.iter()`.
                if let HirExprKind::MethodCall { base: src, method: m, args: a, .. } = &base.kind {
                    if m == "iter" && a.is_empty() {
                        let Some((storage, len_op, elem_ty, elem_chk)) = self.iter_seq_source(bc, src, span) else {
                            return false;
                        };
                        let cap = self.lower_u32_count(bc, &args[0].value, span);
                        let lt = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Lt,
                                lhs: Operand::copy_local(cap),
                                rhs: len_op.clone(),
                            },
                            span,
                        );
                        let eff_len = bc.select_operand(
                            Type::U32,
                            lt,
                            span,
                            |_| Operand::copy_local(cap),
                            |_| len_op,
                        );
                        self.emit_direct_seq_loop(
                            bc,
                            storage,
                            eff_len,
                            &elem_ty,
                            &elem_chk,
                            true,
                            borrow_non_copy,
                            stage_exit_bb,
                            outer_exit_bb,
                            live_drops,
                            span,
                            yield_item,
                        );
                        return true;
                    }
                }
                // Pure 2-pass zero-alloc reversal: count up to `k`, then walk backward from match `k`.
                if !self.is_pure_chain(base) {
                    return false;
                }
                let k_ml = self.lower_u32_count(bc, &args[0].value, span);
                let total_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                let counted_bb = bc.func.add_block();
                let mut count_drops = Vec::new();
                let ok = self.emit_iter_stream(
                    bc,
                    base,
                    counted_bb,
                    counted_bb,
                    true,
                    &mut count_drops,
                    span,
                    &mut |_this, bc, _v, _t, _c, step_bb, exit_bb, _drops| {
                        let has_more = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Lt,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::copy_local(k_ml),
                            },
                            span,
                        );
                        let inc_bb = bc.func.add_block();
                        bc.fork(has_more, inc_bb, exit_bb, span);
                        bc.cur_block = inc_bb;
                        let n = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::WrapAdd,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(total_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        bc.jumps(step_bb);
                    },
                );
                if !ok {
                    return false;
                }
                bc.cur_block = counted_bb;
                bc.terminated = false;
                // Walk full stream backward, dropping trailing items until `full_count <= total_ml`.
                let full_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                let count2_bb = bc.func.add_block();
                let ok2 = self.emit_iter_stream(
                    bc,
                    base,
                    count2_bb,
                    count2_bb,
                    true,
                    &mut count_drops,
                    span,
                    &mut |_this, bc, _v, _t, _c, step_bb, _exit_bb, _drops| {
                        let n = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::WrapAdd,
                                lhs: Operand::copy_local(full_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(full_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        bc.jumps(step_bb);
                    },
                );
                if !ok2 {
                    return false;
                }
                bc.cur_block = count2_bb;
                bc.terminated = false;
                let to_drop = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedSub,
                        lhs: Operand::copy_local(full_ml),
                        rhs: Operand::copy_local(total_ml),
                    },
                    span,
                );
                let drop_ml = bc.value_local(to_drop, Type::U32, span);
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let dropping = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Gt,
                                lhs: Operand::copy_local(drop_ml),
                                rhs: Operand::Const(ConstValue::U32(0)),
                            },
                            span,
                        );
                        let dec_bb = bc.func.add_block();
                        let pass_bb = bc.func.add_block();
                        bc.fork(dropping, dec_bb, pass_bb, span);
                        bc.cur_block = dec_bb;
                        let n = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(drop_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(drop_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        bc.jumps(step_bb);
                        bc.cur_block = pass_bb;
                        yield_item(this, bc, val, ty, chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "skip" if args.len() == 1 => {
                // Direct window reversal when base is a bare `seq.iter()`.
                if let HirExprKind::MethodCall { base: src, method: m, args: a, .. } = &base.kind {
                    if m == "iter" && a.is_empty() {
                        let Some((storage, len_op, elem_ty, elem_chk)) = self.iter_seq_source(bc, src, span) else {
                            return false;
                        };
                        let k_ml = self.lower_u32_count(bc, &args[0].value, span);
                        let len_ml = bc.value_local(len_op, Type::U32, span);
                        let rem_ok = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Gt,
                                lhs: Operand::copy_local(len_ml),
                                rhs: Operand::copy_local(k_ml),
                            },
                            span,
                        );
                        let eff_len = bc.select_operand(
                            Type::U32,
                            rem_ok,
                            span,
                            |bc| {
                                bc.value(
                                    Type::U32,
                                    Rvalue::BinaryOp {
                                        op: BinOp::CheckedSub,
                                        lhs: Operand::copy_local(len_ml),
                                        rhs: Operand::copy_local(k_ml),
                                    },
                                    span,
                                )
                            },
                            |_| Operand::Const(ConstValue::U32(0)),
                        );
                        let eff_ml = bc.value_local(eff_len, Type::U32, span);
                        let i_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                        let head = bc.func.add_block();
                        let body = bc.func.add_block();
                        let step = bc.func.add_block();
                        bc.jumps(head);
                        bc.cur_block = head;
                        let cond = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Lt,
                                lhs: Operand::copy_local(i_ml),
                                rhs: Operand::copy_local(eff_ml),
                            },
                            span,
                        );
                        bc.fork(cond, body, stage_exit_bb, span);
                        bc.cur_block = body;
                        let max_i = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::WrapSub,
                                lhs: Operand::copy_local(len_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        let idx_op = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::WrapSub,
                                lhs: max_i,
                                rhs: Operand::copy_local(i_ml),
                            },
                            span,
                        );
                        let idx_local = bc.value_local(idx_op, Type::U32, span);
                        let elem_place = Place::local(storage).index(idx_local);
                        let (val, yield_ty) = if borrow_non_copy && !self.module.is_type_copy(&elem_ty) {
                            let ref_ty = Type::Ref { mutable: false, inner: Box::new(elem_ty.clone()) };
                            (bc.value(ref_ty.clone(), Rvalue::Borrow { mutable: false, place: elem_place }, span), ref_ty)
                        } else {
                            (self.clone_place(bc, elem_place, &elem_ty, span), elem_ty.clone())
                        };
                        yield_item(self, bc, val, &yield_ty, &elem_chk, step, outer_exit_bb, live_drops);
                        bc.cur_block = step;
                        let next_i = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedAdd,
                                lhs: Operand::copy_local(i_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(i_ml),
                            rvalue: Rvalue::Use(next_i),
                            span,
                        });
                        bc.jumps(head);
                        return true;
                    }
                }
                // Pure 2-pass zero-alloc: count total matches, then emit only first `total - k` from the back.
                if !self.is_pure_chain(base) {
                    return false;
                }
                let k_ml = self.lower_u32_count(bc, &args[0].value, span);
                let total_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                let counted_bb = bc.func.add_block();
                let mut count_drops = Vec::new();
                let ok = self.emit_iter_stream(
                    bc,
                    base,
                    counted_bb,
                    counted_bb,
                    true,
                    &mut count_drops,
                    span,
                    &mut |_this, bc, _v, _t, _c, step_bb, _exit_bb, _drops| {
                        let n = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::WrapAdd,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(total_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        bc.jumps(step_bb);
                    },
                );
                if !ok {
                    return false;
                }
                bc.cur_block = counted_bb;
                bc.terminated = false;
                let gt = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: Operand::copy_local(total_ml),
                        rhs: Operand::copy_local(k_ml),
                    },
                    span,
                );
                let rem_init = bc.select_operand(
                    Type::U32,
                    gt,
                    span,
                    |bc| {
                        bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::copy_local(k_ml),
                            },
                            span,
                        )
                    },
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                let rem_ml = bc.value_local(rem_init, Type::U32, span);
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let has_more = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Gt,
                                lhs: Operand::copy_local(rem_ml),
                                rhs: Operand::Const(ConstValue::U32(0)),
                            },
                            span,
                        );
                        let pass_bb = bc.func.add_block();
                        bc.fork(has_more, pass_bb, stage_exit_bb, span);
                        bc.cur_block = pass_bb;
                        let n = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(rem_ml),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(rem_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        yield_item(this, bc, val, ty, chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "enumerate" if args.is_empty() => {
                if !self.is_pure_chain(base) {
                    return false;
                }
                let idx_ty = match self.check.pointer_width {
                    PointerWidth::W64 => Type::U64,
                    PointerWidth::W32 => Type::U32,
                };
                let (zero, one) = if idx_ty == Type::U64 {
                    (ConstValue::U64(0), ConstValue::U64(1))
                } else {
                    (ConstValue::U32(0), ConstValue::U32(1))
                };
                let total_ml = bc.value_local(Operand::Const(zero), idx_ty.clone(), span);
                let counted_bb = bc.func.add_block();
                let mut count_drops = Vec::new();
                let ok = self.emit_iter_stream(
                    bc,
                    base,
                    counted_bb,
                    counted_bb,
                    true,
                    &mut count_drops,
                    span,
                    &mut |_this, bc, _v, _t, _c, step_bb, _exit_bb, _drops| {
                        let n = bc.value(
                            idx_ty.clone(),
                            Rvalue::BinaryOp {
                                op: BinOp::WrapAdd,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::Const(one.clone()),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(total_ml),
                            rvalue: Rvalue::Use(n),
                            span,
                        });
                        bc.jumps(step_bb);
                    },
                );
                if !ok {
                    return false;
                }
                bc.cur_block = counted_bb;
                bc.terminated = false;
                self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    false,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let next_idx = bc.value(
                            idx_ty.clone(),
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(total_ml),
                                rhs: Operand::Const(one.clone()),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(total_ml),
                            rvalue: Rvalue::Use(next_idx.clone()),
                            span,
                        });
                        let pair_ty = Type::Tuple(vec![idx_ty.clone(), ty.clone()]);
                        let pair_chk = Ty::Tuple(vec![Ty::Int(slime_check::IntTy::Usize), chk.clone()]);
                        let pair = bc.new_temp(pair_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(pair),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Tuple,
                                operands: vec![next_idx, val],
                            },
                            span,
                        });
                        let pair_op = this.read_place_op(&bc.func, Place::local(pair));
                        yield_item(this, bc, pair_op, &pair_ty, &pair_chk, step_bb, exit_bb, drops);
                    },
                )
            }
            _ => false,
        }
    }

    fn is_pure_chain(&self, expr: &HirExpr) -> bool {
        let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind else {
            return false;
        };
        match method.as_str() {
            "iter" => args.is_empty(),
            "rev" | "enumerate" => args.is_empty() && self.is_pure_chain(base),
            "skip" | "take" => args.len() == 1 && self.is_pure_chain(base),
            "filter" | "map" => {
                args.len() == 1 && self.is_pure_chain(base) && is_pure_iter_closure(&args[0].value)
            }
            "chain" | "zip" => {
                args.len() == 1 && self.is_pure_chain(base) && self.is_pure_chain(&args[0].value)
            }
            _ => false,
        }
    }
}
