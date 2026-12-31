//! Zero-allocation inline pull-based iterator stepper for fused `zip` over
//! arbitrary adapted iterator pipelines (`filter`, `map`, `enumerate`, `skip`,
//! `take`, `rev`, `chain`, `zip`).

use slime_check::{PointerWidth, Ty};
use slime_hir::{HirExpr, HirExprKind};
use slime_mir::{
    AggregateKind, BinOp, BlockId, CastKind, ConstValue, LocalId, Operand, Place, Rvalue,
    Span as MirSpan, Statement, Type,
};

use super::{emit_cast, BodyCtx, MirLowerCtx, YieldFn};

pub(super) enum PullIter<'a> {
    Seq {
        storage: LocalId,
        len: LocalId,
        idx: LocalId,
        idx_ty: Type,
        elem_ty: Type,
        elem_chk: Ty,
        reversed: bool,
    },
    Filter {
        inner: Box<PullIter<'a>>,
        pred: &'a HirExpr,
    },
    Map {
        inner: Box<PullIter<'a>>,
        mapper: &'a HirExpr,
        out_ty: Type,
        out_chk: Ty,
    },
    Enumerate {
        inner: Box<PullIter<'a>>,
        counter: LocalId,
        idx_ty: Type,
    },
    Skip {
        inner: Box<PullIter<'a>>,
        rem: LocalId,
    },
    Take {
        inner: Box<PullIter<'a>>,
        rem: LocalId,
    },
    Chain {
        first: Box<PullIter<'a>>,
        second: Box<PullIter<'a>>,
        in_second: LocalId,
    },
    Zip {
        left: Box<PullIter<'a>>,
        right: Box<PullIter<'a>>,
    },
}

impl<'a> PullIter<'a> {
    pub(super) fn elem_ty(&self) -> Type {
        match self {
            Self::Seq { elem_ty, .. } => elem_ty.clone(),
            Self::Filter { inner, .. } | Self::Skip { inner, .. } | Self::Take { inner, .. } => {
                inner.elem_ty()
            }
            Self::Map { out_ty, .. } => out_ty.clone(),
            Self::Enumerate { inner, idx_ty, .. } => Type::Tuple(vec![idx_ty.clone(), inner.elem_ty()]),
            Self::Chain { first, .. } => first.elem_ty(),
            Self::Zip { left, right } => Type::Tuple(vec![left.elem_ty(), right.elem_ty()]),
        }
    }

    pub(super) fn elem_chk(&self) -> Ty {
        match self {
            Self::Seq { elem_chk, .. } => elem_chk.clone(),
            Self::Filter { inner, .. } | Self::Skip { inner, .. } | Self::Take { inner, .. } => {
                inner.elem_chk()
            }
            Self::Map { out_chk, .. } => out_chk.clone(),
            Self::Enumerate { inner, .. } => {
                Ty::Tuple(vec![Ty::Int(slime_check::IntTy::Usize), inner.elem_chk()])
            }
            Self::Chain { first, .. } => first.elem_chk(),
            Self::Zip { left, right } => Ty::Tuple(vec![left.elem_chk(), right.elem_chk()]),
        }
    }
}

impl<'a> MirLowerCtx<'a> {
    /// Builds an inline zero-alloc pull stepper for `expr` (or `None` if unsupported).
    pub(super) fn build_pull_iter<'e>(
        &mut self,
        bc: &mut BodyCtx,
        expr: &'e HirExpr,
        reversed: bool,
        span: MirSpan,
    ) -> Option<PullIter<'e>> {
        let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind else {
            return None;
        };
        match method.as_str() {
            "iter" if args.is_empty() => {
                let (storage, len_op, elem_ty, elem_chk) = self.iter_seq_source(bc, base, span)?;
                let idx_ty = match self.check.pointer_width {
                    PointerWidth::W64 => Type::U64,
                    PointerWidth::W32 => Type::U32,
                };
                let (len_wide, zero) = if idx_ty == Type::U64 {
                    (emit_cast(bc, CastKind::U32ToU64, len_op, Type::U64, span), ConstValue::U64(0))
                } else {
                    (len_op, ConstValue::U32(0))
                };
                let len = bc.value_local(len_wide, idx_ty.clone(), span);
                let idx = bc.value_local(Operand::Const(zero), idx_ty.clone(), span);
                Some(PullIter::Seq { storage, len, idx, idx_ty, elem_ty, elem_chk, reversed })
            }
            "rev" if args.is_empty() => self.build_pull_iter(bc, base, !reversed, span),
            "filter" if args.len() == 1 => {
                let inner = self.build_pull_iter(bc, base, reversed, span)?;
                Some(PullIter::Filter { inner: Box::new(inner), pred: &args[0].value })
            }
            "map" if args.len() == 1 => {
                let inner = self.build_pull_iter(bc, base, reversed, span)?;
                let out_chk = match self.check.expr_types.get(&expr.id) {
                    Some(Ty::Iter(e)) => slime_check::ty::subst_ty(e, &self.type_args),
                    _ => return None,
                };
                let out_ty = self.lower_checked_ty(&out_chk);
                Some(PullIter::Map {
                    inner: Box::new(inner),
                    mapper: &args[0].value,
                    out_ty,
                    out_chk,
                })
            }
            "enumerate" if args.is_empty() && !reversed => {
                let inner = self.build_pull_iter(bc, base, false, span)?;
                let idx_ty = match self.check.pointer_width {
                    PointerWidth::W64 => Type::U64,
                    PointerWidth::W32 => Type::U32,
                };
                let zero = if idx_ty == Type::U64 {
                    ConstValue::U64(0)
                } else {
                    ConstValue::U32(0)
                };
                let counter = bc.value_local(Operand::Const(zero), idx_ty.clone(), span);
                Some(PullIter::Enumerate { inner: Box::new(inner), counter, idx_ty })
            }
            "skip" if args.len() == 1 && !reversed => {
                let inner = self.build_pull_iter(bc, base, false, span)?;
                let rem = self.lower_u32_count(bc, &args[0].value, span);
                Some(PullIter::Skip { inner: Box::new(inner), rem })
            }
            "take" if args.len() == 1 && !reversed => {
                let inner = self.build_pull_iter(bc, base, false, span)?;
                let rem = self.lower_u32_count(bc, &args[0].value, span);
                Some(PullIter::Take { inner: Box::new(inner), rem })
            }
            "chain" if args.len() == 1 => {
                let (first_expr, second_expr) = if reversed {
                    (&args[0].value, base.as_ref())
                } else {
                    (base.as_ref(), &args[0].value)
                };
                let first = self.build_pull_iter(bc, first_expr, reversed, span)?;
                let second = self.build_pull_iter(bc, second_expr, reversed, span)?;
                let in_second = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
                Some(PullIter::Chain { first: Box::new(first), second: Box::new(second), in_second })
            }
            "zip" if args.len() == 1 && !reversed => {
                let left = self.build_pull_iter(bc, base, false, span)?;
                let right = self.build_pull_iter(bc, &args[0].value, false, span)?;
                Some(PullIter::Zip { left: Box::new(left), right: Box::new(right) })
            }
            _ => None,
        }
    }

    /// Emits inline MIR stepping `pull` once: stores the yielded item into `dst` and
    /// jumps to `on_some`, or jumps to `on_none` when exhausted.
    pub(super) fn emit_pull_step<'e>(
        &mut self,
        bc: &mut BodyCtx,
        pull: &PullIter<'e>,
        dst: LocalId,
        on_some: BlockId,
        on_none: BlockId,
        span: MirSpan,
    ) {
        self.emit_pull_step_with_retry(bc, pull, dst, on_some, on_none, span, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_pull_step_with_retry<'e>(
        &mut self,
        bc: &mut BodyCtx,
        pull: &PullIter<'e>,
        dst: LocalId,
        on_some: BlockId,
        on_none: BlockId,
        span: MirSpan,
        retry_bb: Option<BlockId>,
    ) {
        match pull {
            PullIter::Seq { storage, len, idx, idx_ty, elem_ty, reversed, .. } => {
                let one = if *idx_ty == Type::U64 {
                    ConstValue::U64(1)
                } else {
                    ConstValue::U32(1)
                };
                let has_more = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(*idx),
                        rhs: Operand::copy_local(*len),
                    },
                    span,
                );
                let yield_bb = bc.func.add_block();
                bc.fork(has_more, yield_bb, on_none, span);
                bc.cur_block = yield_bb;
                bc.terminated = false;
                let elem_idx_op = if *reversed {
                    let max_i = bc.value(
                        idx_ty.clone(),
                        Rvalue::BinaryOp {
                            op: BinOp::WrapSub,
                            lhs: Operand::copy_local(*len),
                            rhs: Operand::Const(one.clone()),
                        },
                        span,
                    );
                    bc.value(
                        idx_ty.clone(),
                        Rvalue::BinaryOp {
                            op: BinOp::WrapSub,
                            lhs: max_i,
                            rhs: Operand::copy_local(*idx),
                        },
                        span,
                    )
                } else {
                    Operand::copy_local(*idx)
                };
                let elem_idx = bc.value_local(elem_idx_op, idx_ty.clone(), span);
                let val = self.clone_place(bc, Place::local(*storage).index(elem_idx), elem_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(val),
                    span,
                });
                let next_i = bc.value(
                    idx_ty.clone(),
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: Operand::copy_local(*idx),
                        rhs: Operand::Const(one),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(*idx),
                    rvalue: Rvalue::Use(next_i),
                    span,
                });
                bc.jumps(on_some);
            }
            PullIter::Filter { inner, pred } => {
                let inner_ty = inner.elem_ty();
                let loop_bb = if let Some(retry) = retry_bb {
                    retry
                } else {
                    let bb = bc.func.add_block();
                    bc.jumps(bb);
                    bc.cur_block = bb;
                    bc.terminated = false;
                    bb
                };
                let check_bb = bc.func.add_block();
                let item = bc.new_temp(inner_ty.clone(), span);
                self.emit_pull_step_with_retry(bc, inner, item, check_bb, on_none, span, Some(loop_bb));
                bc.cur_block = check_bb;
                bc.terminated = false;
                let (pred_arg, pred_ty) = if self.module.is_type_copy(&inner_ty) {
                    (Operand::Copy(Place::local(item)), inner_ty.clone())
                } else {
                    let ref_ty = Type::Ref { mutable: false, inner: Box::new(inner_ty.clone()) };
                    let r = bc.value(
                        ref_ty.clone(),
                        Rvalue::Borrow { mutable: false, place: Place::local(item) },
                        span,
                    );
                    (r, ref_ty)
                };
                let Some(keep) = self.eval_iter_closure(bc, pred, pred_arg, &pred_ty, span) else {
                    bc.jumps(on_none);
                    return;
                };
                let pass_bb = bc.func.add_block();
                bc.fork(keep, pass_bb, loop_bb, span);
                bc.cur_block = pass_bb;
                bc.terminated = false;
                let fwd = self.read_place_op(&bc.func, Place::local(item));
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(fwd),
                    span,
                });
                bc.jumps(on_some);
            }
            PullIter::Map { inner, mapper, .. } => {
                let inner_ty = inner.elem_ty();
                let map_bb = bc.func.add_block();
                let item = bc.new_temp(inner_ty.clone(), span);
                self.emit_pull_step_with_retry(bc, inner, item, map_bb, on_none, span, retry_bb);
                bc.cur_block = map_bb;
                bc.terminated = false;
                let arg = self.read_place_op(&bc.func, Place::local(item));
                let Some(mapped) = self.eval_iter_closure(bc, mapper, arg, &inner_ty, span) else {
                    bc.jumps(on_none);
                    return;
                };
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(mapped),
                    span,
                });
                bc.jumps(on_some);
            }
            PullIter::Enumerate { inner, counter, idx_ty } => {
                let inner_ty = inner.elem_ty();
                let emit_bb = bc.func.add_block();
                let item = bc.new_temp(inner_ty, span);
                self.emit_pull_step(bc, inner, item, emit_bb, on_none, span);
                bc.cur_block = emit_bb;
                bc.terminated = false;
                let cur_idx = Operand::copy_local(*counter);
                let one = if *idx_ty == Type::U64 {
                    ConstValue::U64(1)
                } else {
                    ConstValue::U32(1)
                };
                let next_idx = bc.value(
                    idx_ty.clone(),
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedAdd,
                        lhs: cur_idx.clone(),
                        rhs: Operand::Const(one),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(*counter),
                    rvalue: Rvalue::Use(next_idx),
                    span,
                });
                let val = self.read_place_op(&bc.func, Place::local(item));
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: vec![cur_idx, val],
                    },
                    span,
                });
                bc.jumps(on_some);
            }
            PullIter::Skip { inner, rem } => {
                let loop_bb = if let Some(retry) = retry_bb {
                    retry
                } else {
                    let bb = bc.func.add_block();
                    bc.jumps(bb);
                    bc.cur_block = bb;
                    bc.terminated = false;
                    bb
                };
                let check_bb = bc.func.add_block();
                let dec_bb = bc.func.add_block();
                self.emit_pull_step_with_retry(bc, inner, dst, check_bb, on_none, span, Some(loop_bb));
                bc.cur_block = check_bb;
                bc.terminated = false;
                let skipping = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: Operand::copy_local(*rem),
                        rhs: Operand::Const(ConstValue::U32(0)),
                    },
                    span,
                );
                bc.fork(skipping, dec_bb, on_some, span);
                bc.cur_block = dec_bb;
                bc.terminated = false;
                let next_rem = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedSub,
                        lhs: Operand::copy_local(*rem),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(*rem),
                    rvalue: Rvalue::Use(next_rem),
                    span,
                });
                bc.jumps(loop_bb);
            }
            PullIter::Take { inner, rem } => {
                let has_more = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: Operand::copy_local(*rem),
                        rhs: Operand::Const(ConstValue::U32(0)),
                    },
                    span,
                );
                let pull_bb = bc.func.add_block();
                bc.fork(has_more, pull_bb, on_none, span);
                bc.cur_block = pull_bb;
                bc.terminated = false;
                let next_rem = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::CheckedSub,
                        lhs: Operand::copy_local(*rem),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(*rem),
                    rvalue: Rvalue::Use(next_rem),
                    span,
                });
                self.emit_pull_step(bc, inner, dst, on_some, on_none, span);
            }
            PullIter::Chain { first, second, in_second } => {
                let first_bb = bc.func.add_block();
                let switch_bb = bc.func.add_block();
                let second_bb = bc.func.add_block();
                bc.fork(Operand::copy_local(*in_second), second_bb, first_bb, span);
                bc.cur_block = first_bb;
                bc.terminated = false;
                self.emit_pull_step(bc, first, dst, on_some, switch_bb, span);
                bc.cur_block = switch_bb;
                bc.terminated = false;
                bc.emit(Statement::Assign {
                    place: Place::local(*in_second),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
                    span,
                });
                bc.jumps(second_bb);
                bc.cur_block = second_bb;
                bc.terminated = false;
                self.emit_pull_step(bc, second, dst, on_some, on_none, span);
            }
            PullIter::Zip { left, right } => {
                let lty = left.elem_ty();
                let rty = right.elem_ty();
                let l_ml = bc.new_temp(lty, span);
                let r_ml = bc.new_temp(rty, span);
                let right_bb = bc.func.add_block();
                let pair_bb = bc.func.add_block();
                self.emit_pull_step(bc, left, l_ml, right_bb, on_none, span);
                bc.cur_block = right_bb;
                bc.terminated = false;
                self.emit_pull_step(bc, right, r_ml, pair_bb, on_none, span);
                bc.cur_block = pair_bb;
                bc.terminated = false;
                let lv = self.read_place_op(&bc.func, Place::local(l_ml));
                let rv = self.read_place_op(&bc.func, Place::local(r_ml));
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: vec![lv, rv],
                    },
                    span,
                });
                bc.jumps(on_some);
            }
        }
    }

    /// Drives a fused zero-alloc `zip` loop using inline pull steppers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_fused_pull_zip<'e>(
        &mut self,
        bc: &mut BodyCtx,
        left_expr: &'e HirExpr,
        right_expr: &'e HirExpr,
        stage_exit_bb: BlockId,
        outer_exit_bb: BlockId,
        live_drops: &mut Vec<LocalId>,
        span: MirSpan,
        yield_item: &mut YieldFn<'_, 'a>,
    ) -> bool {
        let Some(left) = self.build_pull_iter(bc, left_expr, false, span) else {
            return false;
        };
        let Some(right) = self.build_pull_iter(bc, right_expr, false, span) else {
            return false;
        };
        let pair_ty = Type::Tuple(vec![left.elem_ty(), right.elem_ty()]);
        let pair_chk = Ty::Tuple(vec![left.elem_chk(), right.elem_chk()]);
        let l_ml = bc.new_temp(left.elem_ty(), span);
        let r_ml = bc.new_temp(right.elem_ty(), span);
        let head = bc.func.add_block();
        let latch = bc.func.add_block();
        let right_bb = bc.func.add_block();
        let body = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = latch;
        bc.terminated = false;
        bc.jumps(head);
        bc.cur_block = head;
        bc.terminated = false;
        self.emit_pull_step_with_retry(bc, &left, l_ml, right_bb, stage_exit_bb, span, Some(latch));
        bc.cur_block = right_bb;
        bc.terminated = false;
        self.emit_pull_step(bc, &right, r_ml, body, stage_exit_bb, span);
        bc.cur_block = body;
        bc.terminated = false;
        let lv = self.read_place_op(&bc.func, Place::local(l_ml));
        let rv = self.read_place_op(&bc.func, Place::local(r_ml));
        let pair = bc.new_temp(pair_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(pair),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![lv, rv] },
            span,
        });
        let pair_op = self.read_place_op(&bc.func, Place::local(pair));
        yield_item(self, bc, pair_op, &pair_ty, &pair_chk, latch, outer_exit_bb, live_drops);
        true
    }
}
