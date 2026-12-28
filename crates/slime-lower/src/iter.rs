//! Zero-allocation fused iterator chain lowering (`xs.iter().filter(...).map(...).<terminal>`).
//!
//! Compiles an entire chain into a single flat MIR loop with inlined predicates/mappers so
//! LLVM `-O3` matches handwritten `for` loops within `<= 2%` instructions/bytes.

use slime_check::Ty;
use slime_hir::{HirCallArg, HirExpr, HirExprKind, HirPatternKind};
use slime_mir::{BinOp, ConstValue, LocalId, Operand, Place, Rvalue, Span as MirSpan, Statement, Type};

use super::{BodyCtx, MirLowerCtx};

enum IterStage<'a> {
    Filter(&'a HirExpr),
    Map(&'a HirExpr),
}

enum IterTerm<'a> {
    Fold(&'a HirExpr, &'a HirExpr),
    Sum,
    Count,
    Any(&'a HirExpr),
    All(&'a HirExpr),
    Collect,
}

impl<'a> MirLowerCtx<'a> {
    /// Attempts to lower a terminal call on a `Ty::Iter<T>` chain into a single fused MIR loop.
    pub(super) fn lower_iter_terminal(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: slime_hir::HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let term = match method {
            "fold" if args.len() == 2 => IterTerm::Fold(&args[0].value, &args[1].value),
            "sum" if args.is_empty() => IterTerm::Sum,
            "count" if args.is_empty() => IterTerm::Count,
            "any" if args.len() == 1 => IterTerm::Any(&args[0].value),
            "all" if args.len() == 1 => IterTerm::All(&args[0].value),
            "collect" if args.is_empty() => IterTerm::Collect,
            _ => return None,
        };
        let (root_src, mut stages) = collect_iter_chain(base)?;
        stages.reverse();

        let src_chk = match self
            .check
            .expr_types
            .get(&root_src.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?
        {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let elem_chk = match &src_chk {
            Ty::Array(e, _) | Ty::Slice(e) | Ty::VecList(e) => e.as_ref().clone(),
            _ => return None,
        };
        let src_elem_ty = self.lower_checked_ty(&elem_chk);
        let out_ty = self
            .check
            .expr_types
            .get(&call_hir_id)
            .map(|t| self.lower_checked_ty(&slime_check::ty::subst_ty(t, &self.type_args)))
            .unwrap_or(Type::Unit);

        // Bind source storage & length once before the loop.
        let (storage, len_op) = match &src_chk {
            Ty::VecList(_) => {
                let src_place = self.materialize_place(bc, root_src, false, span);
                let len = bc.value(Type::U32, Rvalue::TableLen { table: src_place.clone() }, span);
                let view = self.buffer_view(bc, src_place, false, span);
                (view, len)
            }
            Ty::Array(_, Some(clen)) => {
                let src_place = self.materialize_place(bc, root_src, false, span);
                let src_ty = self.place_ty(&bc.func, &src_place);
                let n = match src_ty {
                    Type::Array(_, n) => n,
                    _ => match clen {
                        slime_check::ConstLen::Value(k) => *k as u32,
                        _ => 0,
                    },
                };
                let holder = if src_place.is_plain_local() {
                    src_place.local
                } else {
                    bc.value_local(Operand::Copy(src_place), src_ty, span)
                };
                (holder, Operand::Const(ConstValue::U32(n)))
            }
            Ty::Slice(_) => {
                let src_place = self.materialize_place(bc, root_src, false, span);
                let len = bc.value(Type::U32, Rvalue::Len(src_place.clone()), span);
                let holder = if src_place.is_plain_local() {
                    src_place.local
                } else {
                    let src_ty = self.place_ty(&bc.func, &src_place);
                    bc.value_local(Operand::Copy(src_place), src_ty, span)
                };
                (holder, len)
            }
            _ => return None,
        };

        // Initialize terminal accumulator / output container before the loop.
        let (res_ml, init_vec_info) = match term {
            IterTerm::Fold(init_expr, _) => {
                let init_op = self.lower_expr_coerced(bc, init_expr, &out_ty, span);
                (bc.value_local(init_op, out_ty.clone(), span), None)
            }
            IterTerm::Sum => {
                let zero = match out_ty {
                    Type::F32 => ConstValue::F32(0.0),
                    Type::F64 => ConstValue::F64(0.0),
                    Type::I64 => ConstValue::I64(0),
                    Type::U64 => ConstValue::U64(0),
                    Type::U32 => ConstValue::U32(0),
                    _ => ConstValue::I32(0),
                };
                (bc.value_local(Operand::Const(zero), out_ty.clone(), span), None)
            }
            IterTerm::Count => {
                let z = match out_ty {
                    Type::U64 => ConstValue::U64(0),
                    _ => ConstValue::U32(0),
                };
                (bc.value_local(Operand::Const(z), out_ty.clone(), span), None)
            }
            IterTerm::Any(_) => (bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span), None),
            IterTerm::All(_) => (bc.value_local(Operand::Const(ConstValue::Bool(true)), Type::Bool, span), None),
            IterTerm::Collect => {
                let elem_ty = match &self.check.expr_types.get(&call_hir_id) {
                    Some(Ty::VecList(e)) => self.lower_checked_ty(&slime_check::ty::subst_ty(e, &self.type_args)),
                    _ => src_elem_ty.clone(),
                };
                let (etid, tid) = self.buffer_for_elem(elem_ty.clone());
                let vec_ml = bc.new_temp(Type::Table(etid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(vec_ml),
                    rvalue: Rvalue::TableNew {
                        table_id: tid,
                        capacity: Operand::Const(ConstValue::U32(0)),
                    },
                    span,
                });
                (vec_ml, Some((tid, elem_ty)))
            }
        };

        let i_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let step = bc.func.add_block();
        let done = bc.func.add_block();

        bc.jumps(head);
        bc.cur_block = head;
        let cond = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(i_ml),
                rhs: len_op,
            },
            span,
        );
        bc.fork(cond, body, done, span);

        bc.cur_block = body;
        let (mut cur_val, mut cur_ty) = if !self.module.is_type_copy(&src_elem_ty) {
            let ref_ty = Type::Ref {
                mutable: false,
                inner: Box::new(src_elem_ty.clone()),
            };
            let val = bc.value(
                ref_ty.clone(),
                Rvalue::Borrow {
                    mutable: false,
                    place: Place::local(storage).index(i_ml),
                },
                span,
            );
            (val, ref_ty)
        } else {
            (self.read_place_op(&bc.func, Place::local(storage).index(i_ml)), src_elem_ty)
        };
        let mut saved_locals: Vec<(slime_hir::LocalId, Option<LocalId>)> = Vec::new();
        let bind_item = |bc: &mut BodyCtx,
                         saved: &mut Vec<(slime_hir::LocalId, Option<LocalId>)>,
                         pat: &slime_hir::HirPattern,
                         val: Operand,
                         ty: Type| {
            let ml = bc.value_local(val, ty.clone(), span);
            if matches!(ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            }
            if let HirPatternKind::Binding { local, .. } = &pat.kind {
                saved.push((*local, bc.locals.insert(*local, ml)));
            }
        };

        for stage in stages {
            match stage {
                IterStage::Filter(pred_expr) => {
                    let HirExprKind::Closure { params, body: pbody, .. } = &pred_expr.kind else {
                        return None;
                    };
                    if let Some((_, pat, _)) = params.first() {
                        bind_item(bc, &mut saved_locals, pat, cur_val.clone(), cur_ty.clone());
                    }
                    let keep = self.lower_expr(bc, pbody);
                    let next_bb = bc.func.add_block();
                    bc.fork(keep, next_bb, step, span);
                    bc.cur_block = next_bb;
                }
                IterStage::Map(map_expr) => {
                    let HirExprKind::Closure { params, body: mbody, .. } = &map_expr.kind else {
                        return None;
                    };
                    if let Some((_, pat, _)) = params.first() {
                        bind_item(bc, &mut saved_locals, pat, cur_val, cur_ty.clone());
                    }
                    cur_val = self.lower_expr(bc, mbody);
                    cur_ty = self.operand_ty(&bc.func, &cur_val);
                }
            }
        }

        // Inline terminal action inside the fused loop body.
        match term {
            IterTerm::Fold(_, step_expr) => {
                let HirExprKind::Closure { params, body: fbody, .. } = &step_expr.kind else {
                    return None;
                };
                if let Some((_, pat, _)) = params.first() {
                    if let HirPatternKind::Binding { local, .. } = &pat.kind {
                        saved_locals.push((*local, bc.locals.insert(*local, res_ml)));
                    }
                }
                if let Some((_, pat, _)) = params.get(1) {
                    bind_item(bc, &mut saved_locals, pat, cur_val, cur_ty);
                }
                let next_acc = self.lower_expr_coerced(bc, fbody, &out_ty, span);
                bc.emit(Statement::Assign {
                    place: Place::local(res_ml),
                    rvalue: Rvalue::Use(next_acc),
                    span,
                });
                bc.jumps(step);
            }
            IterTerm::Sum => {
                let op = if out_ty.is_float() { BinOp::FAdd } else { BinOp::CheckedAdd };
                let sum = bc.value(
                    out_ty.clone(),
                    Rvalue::BinaryOp { op, lhs: Operand::copy_local(res_ml), rhs: cur_val },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(res_ml),
                    rvalue: Rvalue::Use(sum),
                    span,
                });
                bc.jumps(step);
            }
            IterTerm::Count => {
                let one = match out_ty {
                    Type::U64 => ConstValue::U64(1),
                    _ => ConstValue::U32(1),
                };
                let next_c = bc.value(
                    out_ty.clone(),
                    Rvalue::BinaryOp {
                        op: BinOp::WrapAdd,
                        lhs: Operand::copy_local(res_ml),
                        rhs: Operand::Const(one),
                    },
                    span,
                );
                bc.emit(Statement::Assign {
                    place: Place::local(res_ml),
                    rvalue: Rvalue::Use(next_c),
                    span,
                });
                bc.jumps(step);
            }
            IterTerm::Any(pred_expr) => {
                let HirExprKind::Closure { params, body: pbody, .. } = &pred_expr.kind else {
                    return None;
                };
                if let Some((_, pat, _)) = params.first() {
                    bind_item(bc, &mut saved_locals, pat, cur_val, cur_ty);
                }
                let hit = self.lower_expr(bc, pbody);
                let found_bb = bc.func.add_block();
                bc.fork(hit, found_bb, step, span);
                bc.cur_block = found_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(res_ml),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
                    span,
                });
                bc.jumps(done);
            }
            IterTerm::All(pred_expr) => {
                let HirExprKind::Closure { params, body: pbody, .. } = &pred_expr.kind else {
                    return None;
                };
                if let Some((_, pat, _)) = params.first() {
                    bind_item(bc, &mut saved_locals, pat, cur_val, cur_ty);
                }
                let ok = self.lower_expr(bc, pbody);
                let fail_bb = bc.func.add_block();
                bc.fork(ok, step, fail_bb, span);
                bc.cur_block = fail_bb;
                bc.emit(Statement::Assign {
                    place: Place::local(res_ml),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))),
                    span,
                });
                bc.jumps(done);
            }
            IterTerm::Collect => {
                let (tid, _) = init_vec_info?;
                let _ = bc.value(
                    Type::Handle(tid),
                    Rvalue::TableInsert {
                        table: Place::local(res_ml),
                        value: cur_val,
                    },
                    span,
                );
                bc.jumps(step);
            }
        }

        for (hl, prev) in saved_locals.into_iter().rev() {
            if let Some(old) = prev {
                bc.locals.insert(hl, old);
            } else {
                bc.locals.remove(&hl);
            }
        }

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

        bc.cur_block = done;
        bc.terminated = false;
        Some(self.read_place_op(&bc.func, Place::local(res_ml)))
    }
}

fn collect_iter_chain(mut expr: &HirExpr) -> Option<(&HirExpr, Vec<IterStage<'_>>)> {
    let mut stages = Vec::new();
    loop {
        match &expr.kind {
            HirExprKind::MethodCall { base, method, args, .. } => match method.as_str() {
                "iter" if args.is_empty() => return Some((base, stages)),
                "filter" if args.len() == 1 => {
                    stages.push(IterStage::Filter(&args[0].value));
                    expr = base;
                }
                "map" if args.len() == 1 => {
                    stages.push(IterStage::Map(&args[0].value));
                    expr = base;
                }
                _ => return None,
            },
            _ => return None,
        }
    }
}
