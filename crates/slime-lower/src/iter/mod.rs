//! Zero-allocation fused iterator chain lowering (`xs.iter()...<terminal>` and `for ... in xs.iter()...`).
//!
//! Compiles iterator pipelines (`filter`, `map`, `enumerate`, `zip`, `skip`, `take`, `rev`,
//! `chain`, `flat_map`) into flat MIR loops with inlined callbacks so LLVM `-O3` matches
//! handwritten `for` loops. Non-Copy elements are borrowed by reference (`Type::Ref` +
//! `is_ref_param`) on read-only terminals (`any`, `all`, `count`, `sum`, `fold`) to preserve
//! zero-allocation `@no_alloc` iteration.

use slime_check::{PointerWidth, Ty};
use slime_hir::{HirBlock, HirCallArg, HirExpr, HirExprKind, HirPattern, HirPatternKind};
use slime_mir::{
    AggregateKind, BinOp, BlockId, CastKind, ConstValue, LocalId, Operand, Place, Rvalue,
    Span as MirSpan, Statement, Type,
};

use super::{emit_cast, text_type, BodyCtx, LoopFrame, MirLowerCtx};
pub(crate) mod for_loop;
mod rev;
pub(crate) mod yield_gen;
mod zip;

enum IterTerm<'a> {
    Fold(&'a HirExpr, &'a HirExpr),
    Sum,
    Count,
    Any(&'a HirExpr),
    All(&'a HirExpr),
    Find(&'a HirExpr),
    Collect,
}

type YieldFn<'y, 'a> = dyn FnMut(
        &mut MirLowerCtx<'a>,
        &mut BodyCtx,
        Operand,
        &Type,
        &Ty,
        BlockId,
        BlockId,
        &mut Vec<LocalId>,
    ) + 'y;

impl<'a> MirLowerCtx<'a> {
    /// Lowers `for pat in iter_expr { body }` over any `Ty::Iter<T>` chain.
    pub(super) fn lower_for_iter(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let exit_bb = bc.func.add_block();
        let mut live_drops = Vec::new();
        let ok = self.emit_iter_stream(
            bc,
            iter,
            exit_bb,
            exit_bb,
            false,
            &mut live_drops,
            span,
            &mut |this, bc, item_op, item_ty, _item_chk, step_bb, break_bb, _drops| {
                let saved = bc.locals.clone();
                if binders.len() == 1 {
                    let tmp = bc.value_local(item_op, item_ty.clone(), span);
                    this.bind_pattern_mir(bc, Place::local(tmp), item_ty, &binders[0].1, span);
                } else if let Type::Tuple(ts) = item_ty {
                    let row = bc.value_local(item_op, item_ty.clone(), span);
                    for (fi, ((_, pat), fty)) in binders.iter().zip(ts.iter()).enumerate() {
                        this.bind_pattern_mir(bc, Place::local(row).field(fi as u32), fty, pat, span);
                    }
                }
                bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), break_bb, step_bb, None));
                let _ = this.lower_block(bc, body);
                bc.loop_stack.pop();
                if !bc.terminated {
                    bc.jumps(step_bb);
                }
                bc.locals = saved;
            },
        );
        if !ok {
            return self.unsupported_value(span, "unsupported iterator expression in `for` loop");
        }
        bc.cur_block = exit_bb;
        bc.terminated = false;
        Operand::Const(ConstValue::Unit)
    }

    /// Attempts to lower a terminal call on a `Ty::Iter<T>` chain into a fused MIR loop.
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
            "find" if args.len() == 1 => IterTerm::Find(&args[0].value),
            "collect" if args.is_empty() => IterTerm::Collect,
            _ => return None,
        };
        let borrow_non_copy = matches!(
            term,
            IterTerm::Fold(..) | IterTerm::Sum | IterTerm::Count | IterTerm::Any(_) | IterTerm::All(_)
        );

        let out_chk = self
            .check
            .expr_types
            .get(&call_hir_id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))
            .unwrap_or(Ty::Unit);
        let out_ty = self.lower_checked_ty(&out_chk);
        let elem_chk = match self.check.expr_types.get(&base.id) {
            Some(Ty::Iter(e)) => slime_check::ty::subst_ty(e, &self.type_args),
            _ => return None,
        };
        let elem_ty = self.lower_checked_ty(&elem_chk);

        let (res_ml, vec_tid, find_enum_id) = match term {
            IterTerm::Fold(init_expr, _) => {
                let init_op = self.lower_expr_coerced(bc, init_expr, &out_ty, span);
                (bc.value_local(init_op, out_ty.clone(), span), None, None)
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
                (bc.value_local(Operand::Const(zero), out_ty.clone(), span), None, None)
            }
            IterTerm::Count => {
                let z = match out_ty {
                    Type::U64 => ConstValue::U64(0),
                    _ => ConstValue::U32(0),
                };
                (bc.value_local(Operand::Const(z), out_ty.clone(), span), None, None)
            }
            IterTerm::Any(_) => (
                bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span),
                None,
                None,
            ),
            IterTerm::All(_) => (
                bc.value_local(Operand::Const(ConstValue::Bool(true)), Type::Bool, span),
                None,
                None,
            ),
            IterTerm::Find(_) => {
                let eid = self.ensure_option_enum(elem_ty.clone());
                let dst = bc.new_temp(Type::Enum(eid), span);
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: eid, variant: 0 },
                        operands: Vec::new(),
                    },
                    span,
                });
                (dst, None, Some(eid))
            }
            IterTerm::Collect => match &out_chk {
                Ty::Map(..) | Ty::Set(_) => {
                    let init = self.collection_new(bc, &out_chk, "new", &[], span);
                    (bc.value_local(init, out_ty.clone(), span), None, None)
                }
                Ty::String => {
                    let (etid, tid) = self.buffer_type(&Ty::String);
                    let dst = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(dst),
                        rvalue: Rvalue::TableNew {
                            table_id: tid,
                            capacity: Operand::Const(ConstValue::U32(0)),
                        },
                        span,
                    });
                    (dst, Some(tid), None)
                }
                _ => {
                    let ety = match &out_chk {
                        Ty::VecList(e) => self.lower_checked_ty(e),
                        _ => elem_ty.clone(),
                    };
                    let (etid, tid) = self.buffer_for_elem(ety);
                    let dst = bc.new_temp(Type::Table(etid), span);
                    bc.emit(Statement::Assign {
                        place: Place::local(dst),
                        rvalue: Rvalue::TableNew {
                            table_id: tid,
                            capacity: Operand::Const(ConstValue::U32(0)),
                        },
                        span,
                    });
                    (dst, Some(tid), None)
                }
            },
        };

        let done_bb = bc.func.add_block();
        let mut live_drops = Vec::new();
        let ok = self.emit_iter_stream(
            bc,
            base,
            done_bb,
            done_bb,
            borrow_non_copy,
            &mut live_drops,
            span,
            &mut |this, bc, cur_val, cur_ty, cur_chk, step_bb, exit_bb, _drops| {
                match term {
                    IterTerm::Fold(_, step_expr) => {
                        let HirExprKind::Closure { params, body: fbody, .. } = &step_expr.kind else {
                            return;
                        };
                        let saved = bc.locals.clone();
                        if let Some((_, pat, _)) = params.first() {
                            if let HirPatternKind::Binding { local, subpattern: None, .. } = &pat.kind {
                                bc.locals.insert(*local, res_ml);
                            } else {
                                this.bind_pattern_mir(bc, Place::local(res_ml), &out_ty, pat, span);
                            }
                        }
                        let item_ml = bc.value_local(cur_val, cur_ty.clone(), span);
                        if matches!(cur_ty, Type::Ref { .. }) {
                            bc.is_ref_param.insert(item_ml, true);
                        }
                        if let Some((_, pat, _)) = params.get(1) {
                            if let HirPatternKind::Binding { local, subpattern: None, .. } = &pat.kind {
                                bc.locals.insert(*local, item_ml);
                            } else {
                                this.bind_pattern_mir(bc, Place::local(item_ml), cur_ty, pat, span);
                            }
                        }
                        let next_acc = this.lower_expr_coerced(bc, fbody, &out_ty, span);
                        bc.emit(Statement::Assign {
                            place: Place::local(res_ml),
                            rvalue: Rvalue::Use(next_acc),
                            span,
                        });
                        bc.locals = saved;
                        bc.jumps(step_bb);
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
                        bc.jumps(step_bb);
                    }
                    IterTerm::Count => {
                        let one = match out_ty {
                            Type::U64 => ConstValue::U64(1),
                            _ => ConstValue::U32(1),
                        };
                        let next_c = bc.value(
                            out_ty.clone(),
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedAdd,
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
                        bc.jumps(step_bb);
                    }
                    IterTerm::Any(pred_expr) => {
                        let Some(hit) = this.eval_iter_closure(bc, pred_expr, cur_val, cur_ty, span) else {
                            return;
                        };
                        let found_bb = bc.func.add_block();
                        bc.fork(hit, found_bb, step_bb, span);
                        bc.cur_block = found_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(res_ml),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))),
                            span,
                        });
                        bc.jumps(exit_bb);
                    }
                    IterTerm::All(pred_expr) => {
                        let Some(ok) = this.eval_iter_closure(bc, pred_expr, cur_val, cur_ty, span) else {
                            return;
                        };
                        let fail_bb = bc.func.add_block();
                        bc.fork(ok, step_bb, fail_bb, span);
                        bc.cur_block = fail_bb;
                        bc.emit(Statement::Assign {
                            place: Place::local(res_ml),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(false))),
                            span,
                        });
                        bc.jumps(exit_bb);
                    }
                    IterTerm::Find(pred_expr) => {
                        let val_ml = bc.value_local(cur_val, cur_ty.clone(), span);
                        let pred_arg = this.clone_place(bc, Place::local(val_ml), cur_ty, span);
                        let Some(hit) = this.eval_iter_closure(bc, pred_expr, pred_arg, cur_ty, span) else {
                            return;
                        };
                        let found_bb = bc.func.add_block();
                        bc.fork(hit, found_bb, step_bb, span);
                        bc.cur_block = found_bb;
                        let eid = find_enum_id.expect("find option enum");
                        bc.emit(Statement::Assign {
                            place: Place::local(res_ml),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Enum { enum_id: eid, variant: 1 },
                                operands: vec![Operand::move_local(val_ml)],
                            },
                            span,
                        });
                        bc.jumps(exit_bb);
                    }
                    IterTerm::Collect => {
                        match &out_chk {
                            Ty::Map(_, _) => {
                                let pair = bc.value_local(cur_val, cur_ty.clone(), span);
                                let key_op = this.read_place_op(&bc.func, Place::local(pair).field(0));
                                let val_op = this.read_place_op(&bc.func, Place::local(pair).field(1));
                                this.insert_into_index(
                                    bc,
                                    Place::local(res_ml),
                                    &out_chk,
                                    key_op,
                                    Some(val_op),
                                    span,
                                );
                            }
                            Ty::Set(_) => {
                                this.insert_into_index(
                                    bc,
                                    Place::local(res_ml),
                                    &out_chk,
                                    cur_val,
                                    None,
                                    span,
                                );
                            }
                            Ty::String => {
                                let tid = vec_tid.expect("string tid");
                                if matches!(cur_chk, Ty::Char) {
                                    let _ = this.append_scalar(bc, Place::local(res_ml), tid, cur_val, span);
                                } else if matches!(cur_chk, Ty::String) {
                                    let tmp = bc.value_local(cur_val, cur_ty.clone(), span);
                                    let view = this.buffer_view(bc, Place::local(tmp), false, span);
                                    this.push_slice_into_buf(bc, &Place::local(res_ml), tid, &Place::local(view), span);
                                } else {
                                    let tmp = bc.new_temp(text_type(), span);
                                    bc.func.narrow_views.insert(tmp, 8);
                                    bc.emit(Statement::Assign {
                                        place: Place::local(tmp),
                                        rvalue: Rvalue::Use(cur_val),
                                        span,
                                    });
                                    this.push_slice_into_buf(bc, &Place::local(res_ml), tid, &Place::local(tmp), span);
                                }
                            }
                            _ => {
                                let tid = vec_tid.expect("vec tid");
                                let _ = bc.value(
                                    Type::Handle(tid),
                                    Rvalue::TableInsert {
                                        table: Place::local(res_ml),
                                        value: cur_val,
                                    },
                                    span,
                                );
                            }
                        }
                        bc.jumps(step_bb);
                    }
                }
            },
        );
        if !ok {
            return None;
        }
        bc.cur_block = done_bb;
        bc.terminated = false;
        Some(self.read_place_op(&bc.func, Place::local(res_ml)))
    }

    fn eval_iter_closure(
        &mut self,
        bc: &mut BodyCtx,
        closure: &HirExpr,
        item_op: Operand,
        item_ty: &Type,
        span: MirSpan,
    ) -> Option<Operand> {
        let HirExprKind::Closure { params, body, .. } = &closure.kind else {
            return None;
        };
        let saved = bc.locals.clone();
        let item_ml = bc.value_local(item_op, item_ty.clone(), span);
        if matches!(item_ty, Type::Ref { .. }) {
            bc.is_ref_param.insert(item_ml, true);
        }
        if let Some((_, pat, _)) = params.first() {
            if let HirPatternKind::Binding { local, subpattern: None, .. } = &pat.kind {
                bc.locals.insert(*local, item_ml);
            } else {
                self.bind_pattern_mir(bc, Place::local(item_ml), item_ty, pat, span);
            }
        }
        let val = self.lower_expr(bc, body);
        bc.locals = saved;
        Some(val)
    }

    fn lower_u32_count(&mut self, bc: &mut BodyCtx, expr: &HirExpr, span: MirSpan) -> LocalId {
        let raw = self.lower_expr(bc, expr);
        let u32_op = match self.operand_ty(&bc.func, &raw) {
            Type::U64 => {
                // Saturate counts above u32::MAX instead of trapping on W64 slices/ranges.
                let over = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: raw.clone(),
                        rhs: Operand::Const(ConstValue::U64(u64::from(u32::MAX))),
                    },
                    span,
                );
                let dst = bc.new_temp(Type::U32, span);
                let sat_bb = bc.func.add_block();
                let ok_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(over, sat_bb, ok_bb, span);
                bc.cur_block = sat_bb;
                bc.terminated = false;
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::MAX))),
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = ok_bb;
                bc.terminated = false;
                let trunc = emit_cast(bc, CastKind::U64ToU32Checked, raw, Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(trunc),
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                bc.terminated = false;
                return dst;
            }
            Type::I64 => {
                let u = emit_cast(bc, CastKind::I64ToU64Checked, raw, Type::U64, span);
                let over = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Gt,
                        lhs: u.clone(),
                        rhs: Operand::Const(ConstValue::U64(u64::from(u32::MAX))),
                    },
                    span,
                );
                let dst = bc.new_temp(Type::U32, span);
                let sat_bb = bc.func.add_block();
                let ok_bb = bc.func.add_block();
                let join_bb = bc.func.add_block();
                bc.fork(over, sat_bb, ok_bb, span);
                bc.cur_block = sat_bb;
                bc.terminated = false;
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(u32::MAX))),
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = ok_bb;
                bc.terminated = false;
                let trunc = emit_cast(bc, CastKind::U64ToU32Checked, u, Type::U32, span);
                bc.emit(Statement::Assign {
                    place: Place::local(dst),
                    rvalue: Rvalue::Use(trunc),
                    span,
                });
                bc.jumps(join_bb);
                bc.cur_block = join_bb;
                bc.terminated = false;
                return dst;
            }
            Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, raw, Type::U32, span),
            _ => raw,
        };
        bc.value_local(u32_op, Type::U32, span)
    }

    fn iter_seq_source(
        &mut self,
        bc: &mut BodyCtx,
        src_expr: &HirExpr,
        span: MirSpan,
    ) -> Option<(LocalId, Operand, Type, Ty)> {
        let src_chk = match self
            .check
            .expr_types
            .get(&src_expr.id)
            .map(|t| slime_check::ty::subst_ty(t, &self.type_args))?
        {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let elem_chk = match &src_chk {
            Ty::Array(e, _) | Ty::Slice(e) | Ty::VecList(e) => e.as_ref().clone(),
            _ => return None,
        };
        let elem_ty = self.lower_checked_ty(&elem_chk);
        let (storage, len_op) = self.bind_seq_storage(bc, src_expr, &src_chk, span)?;
        Some((storage, len_op, elem_ty, elem_chk))
    }

    fn bind_seq_storage(
        &mut self,
        bc: &mut BodyCtx,
        src_expr: &HirExpr,
        src_chk: &Ty,
        span: MirSpan,
    ) -> Option<(LocalId, Operand)> {
        match src_chk {
            Ty::VecList(_) => {
                let src_place = self.materialize_place(bc, src_expr, false, span);
                let len = bc.value(Type::U32, Rvalue::TableLen { table: src_place.clone() }, span);
                let view = self.buffer_view(bc, src_place, false, span);
                Some((view, len))
            }
            Ty::Array(_, Some(clen)) => {
                let src_place = self.materialize_place(bc, src_expr, false, span);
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
                Some((holder, Operand::Const(ConstValue::U32(n))))
            }
            Ty::Slice(_) => {
                let src_place = self.materialize_place(bc, src_expr, false, span);
                let len = bc.value(Type::U32, Rvalue::Len(src_place.clone()), span);
                let holder = if src_place.is_plain_local() {
                    src_place.local
                } else {
                    let src_ty = self.place_ty(&bc.func, &src_place);
                    bc.value_local(Operand::Copy(src_place), src_ty, span)
                };
                Some((holder, len))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_direct_seq_loop(
        &mut self,
        bc: &mut BodyCtx,
        storage: LocalId,
        len_op: Operand,
        elem_ty: &Type,
        elem_chk: &Ty,
        reversed: bool,
        borrow_non_copy: bool,
        stage_exit_bb: BlockId,
        outer_exit_bb: BlockId,
        live_drops: &mut Vec<LocalId>,
        span: MirSpan,
        yield_item: &mut YieldFn<'_, 'a>,
    ) {
        let idx_ty = match self.check.pointer_width {
            PointerWidth::W64 => Type::U64,
            PointerWidth::W32 => Type::U32,
        };
        let (len_wide, zero, one) = if idx_ty == Type::U64 {
            (
                emit_cast(bc, CastKind::U32ToU64, len_op, Type::U64, span),
                ConstValue::U64(0),
                ConstValue::U64(1),
            )
        } else {
            (len_op, ConstValue::U32(0), ConstValue::U32(1))
        };
        let len_ml = bc.value_local(len_wide, idx_ty.clone(), span);
        let i_ml = bc.value_local(Operand::Const(zero), idx_ty.clone(), span);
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
                rhs: Operand::copy_local(len_ml),
            },
            span,
        );
        bc.fork(cond, body, stage_exit_bb, span);
        bc.cur_block = body;
        let idx_op = if reversed {
            let max_i = bc.value(
                idx_ty.clone(),
                Rvalue::BinaryOp {
                    op: BinOp::WrapSub,
                    lhs: Operand::copy_local(len_ml),
                    rhs: Operand::Const(one.clone()),
                },
                span,
            );
            bc.value(
                idx_ty.clone(),
                Rvalue::BinaryOp {
                    op: BinOp::WrapSub,
                    lhs: max_i,
                    rhs: Operand::copy_local(i_ml),
                },
                span,
            )
        } else {
            Operand::copy_local(i_ml)
        };
        let idx_local = bc.value_local(idx_op, idx_ty.clone(), span);
        let elem_place = Place::local(storage).index(idx_local);
        let (val, yield_ty) = if borrow_non_copy && !self.module.is_type_copy(elem_ty) {
            let ref_ty = Type::Ref {
                mutable: false,
                inner: Box::new(elem_ty.clone()),
            };
            let v = bc.value(
                ref_ty.clone(),
                Rvalue::Borrow {
                    mutable: false,
                    place: elem_place,
                },
                span,
            );
            (v, ref_ty)
        } else {
            (self.clone_place(bc, elem_place, elem_ty, span), elem_ty.clone())
        };
        yield_item(self, bc, val, &yield_ty, elem_chk, step, outer_exit_bb, live_drops);
        bc.cur_block = step;
        let next_i = bc.value(
            idx_ty,
            Rvalue::BinaryOp {
                op: BinOp::CheckedAdd,
                lhs: Operand::copy_local(i_ml),
                rhs: Operand::Const(one),
            },
            span,
        );
        bc.emit(Statement::Assign {
            place: Place::local(i_ml),
            rvalue: Rvalue::Use(next_i),
            span,
        });
        bc.jumps(head);
    }

    /// Evaluates `skip`/`take` counts along a linear stream spine left-to-right so
    /// side effects and MIR local ordering match source order.
    fn pre_lower_iter_counts(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        span: MirSpan,
        counts: &mut std::collections::HashMap<slime_hir::HirId, LocalId>,
    ) {
        let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind else {
            return;
        };
        match method.as_str() {
            "skip" | "take" if args.len() == 1 => {
                self.pre_lower_iter_counts(bc, base, span, counts);
                let rem = self.lower_u32_count(bc, &args[0].value, span);
                counts.insert(expr.id, rem);
            }
            "filter" | "map" | "enumerate" => {
                self.pre_lower_iter_counts(bc, base, span, counts);
            }
            _ => {}
        }
    }

    /// Recursively fuses an iterator chain into nested/flat MIR blocks invoking `yield_item`.
    #[allow(clippy::too_many_arguments)]
    fn emit_iter_stream(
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
        let mut counts = std::collections::HashMap::new();
        self.pre_lower_iter_counts(bc, expr, span, &mut counts);
        self.emit_iter_stream_with_counts(
            bc,
            expr,
            stage_exit_bb,
            outer_exit_bb,
            borrow_non_copy,
            live_drops,
            span,
            &mut counts,
            yield_item,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_iter_stream_with_counts(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        stage_exit_bb: BlockId,
        outer_exit_bb: BlockId,
        borrow_non_copy: bool,
        live_drops: &mut Vec<LocalId>,
        span: MirSpan,
        counts: &mut std::collections::HashMap<slime_hir::HirId, LocalId>,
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
                    false,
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
                if self.try_emit_rev_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    yield_item,
                ) {
                    return true;
                }
                let Some((buf, len, elem_ty, elem_chk)) =
                    self.collect_iter_to_buf(bc, base, outer_exit_bb, span)
                else {
                    return false;
                };
                let view = self.buffer_view(bc, Place::local(buf), false, span);
                let rev_done = bc.func.add_block();
                let rev_early = bc.func.add_block();
                live_drops.push(buf);
                self.emit_direct_seq_loop(
                    bc,
                    view,
                    len,
                    &elem_ty,
                    &elem_chk,
                    true,
                    borrow_non_copy,
                    rev_done,
                    rev_early,
                    live_drops,
                    span,
                    yield_item,
                );
                live_drops.pop();
                bc.cur_block = rev_early;
                bc.terminated = false;
                bc.emit(Statement::Drop { place: Place::local(buf), span });
                bc.jumps(outer_exit_bb);
                bc.cur_block = rev_done;
                bc.terminated = false;
                bc.emit(Statement::Drop { place: Place::local(buf), span });
                bc.jumps(stage_exit_bb);
                true
            }
            "filter" if args.len() == 1 => {
                let pred = &args[0].value;
                self.emit_iter_stream_with_counts(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    counts,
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
                self.emit_iter_stream_with_counts(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    counts,
                    &mut |this, bc, val, ty, _chk, step_bb, exit_bb, drops| {
                        let Some(mapped) = this.eval_iter_closure(bc, mapper, val, ty, span) else {
                            return;
                        };
                        let mapped_ty = this.operand_ty(&bc.func, &mapped);
                        yield_item(this, bc, mapped, &mapped_ty, &out_elem_chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "enumerate" if args.is_empty() => {
                let idx_ty = match self.check.pointer_width {
                    PointerWidth::W64 => Type::U64,
                    PointerWidth::W32 => Type::U32,
                };
                let zero = if idx_ty == Type::U64 {
                    ConstValue::U64(0)
                } else {
                    ConstValue::U32(0)
                };
                let one = if idx_ty == Type::U64 {
                    ConstValue::U64(1)
                } else {
                    ConstValue::U32(1)
                };
                let counter = bc.value_local(Operand::Const(zero), idx_ty.clone(), span);
                self.emit_iter_stream_with_counts(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    false,
                    live_drops,
                    span,
                    counts,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let cur_idx = bc.value(idx_ty.clone(), Rvalue::Use(Operand::copy_local(counter)), span);
                        let next_idx = bc.value(
                            idx_ty.clone(),
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedAdd,
                                lhs: Operand::copy_local(counter),
                                rhs: Operand::Const(one.clone()),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(counter),
                            rvalue: Rvalue::Use(next_idx),
                            span,
                        });
                        let pair_ty = Type::Tuple(vec![idx_ty.clone(), ty.clone()]);
                        let pair_chk = Ty::Tuple(vec![Ty::Int(slime_check::IntTy::Usize), chk.clone()]);
                        let pair = bc.new_temp(pair_ty.clone(), span);
                        bc.emit(Statement::Assign {
                            place: Place::local(pair),
                            rvalue: Rvalue::Aggregate {
                                kind: AggregateKind::Tuple,
                                operands: vec![cur_idx, val],
                            },
                            span,
                        });
                        let pair_op = this.read_place_op(&bc.func, Place::local(pair));
                        yield_item(this, bc, pair_op, &pair_ty, &pair_chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "skip" if args.len() == 1 => {
                let rem = counts
                    .remove(&expr.id)
                    .unwrap_or_else(|| self.lower_u32_count(bc, &args[0].value, span));
                self.emit_iter_stream_with_counts(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    counts,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let skipping = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Gt,
                                lhs: Operand::copy_local(rem),
                                rhs: Operand::Const(ConstValue::U32(0)),
                            },
                            span,
                        );
                        let dec_bb = bc.func.add_block();
                        let pass_bb = bc.func.add_block();
                        bc.fork(skipping, dec_bb, pass_bb, span);
                        bc.cur_block = dec_bb;
                        let next_rem = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(rem),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(rem),
                            rvalue: Rvalue::Use(next_rem),
                            span,
                        });
                        bc.jumps(step_bb);
                        bc.cur_block = pass_bb;
                        yield_item(this, bc, val, ty, chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "take" if args.len() == 1 => {
                let rem = counts
                    .remove(&expr.id)
                    .unwrap_or_else(|| self.lower_u32_count(bc, &args[0].value, span));
                let drop_depth = live_drops.len();
                self.emit_iter_stream_with_counts(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    counts,
                    &mut |this, bc, val, ty, chk, step_bb, exit_bb, drops| {
                        let has_more = bc.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Gt,
                                lhs: Operand::copy_local(rem),
                                rhs: Operand::Const(ConstValue::U32(0)),
                            },
                            span,
                        );
                        let pass_bb = bc.func.add_block();
                        if drops.len() > drop_depth {
                            let stop_bb = bc.func.add_block();
                            bc.fork(has_more, pass_bb, stop_bb, span);
                            bc.cur_block = stop_bb;
                            for &buf in drops[drop_depth..].iter().rev() {
                                bc.emit(Statement::Drop { place: Place::local(buf), span });
                            }
                            bc.jumps(stage_exit_bb);
                        } else {
                            bc.fork(has_more, pass_bb, stage_exit_bb, span);
                        }
                        bc.cur_block = pass_bb;
                        let next_rem = bc.value(
                            Type::U32,
                            Rvalue::BinaryOp {
                                op: BinOp::CheckedSub,
                                lhs: Operand::copy_local(rem),
                                rhs: Operand::Const(ConstValue::U32(1)),
                            },
                            span,
                        );
                        bc.emit(Statement::Assign {
                            place: Place::local(rem),
                            rvalue: Rvalue::Use(next_rem),
                            span,
                        });
                        yield_item(this, bc, val, ty, chk, step_bb, exit_bb, drops);
                    },
                )
            }
            "chain" if args.len() == 1 => {
                let second_bb = bc.func.add_block();
                if !self.emit_iter_stream(bc, base, second_bb, outer_exit_bb, borrow_non_copy, live_drops, span, yield_item) {
                    return false;
                }
                bc.cur_block = second_bb;
                bc.terminated = false;
                self.emit_iter_stream(
                    bc,
                    &args[0].value,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    yield_item,
                )
            }
            "zip" if args.len() == 1 => {
                let (fast_a, fast_b) = (
                    match &base.kind {
                        HirExprKind::MethodCall { base: src_a, method: ma, args: aa, .. }
                            if ma == "iter" && aa.is_empty() =>
                        {
                            self.iter_seq_source(bc, src_a, span)
                        }
                        _ => None,
                    },
                    match &args[0].value.kind {
                        HirExprKind::MethodCall { base: src_b, method: mb, args: ab, .. }
                            if mb == "iter" && ab.is_empty() =>
                        {
                            self.iter_seq_source(bc, src_b, span)
                        }
                        _ => None,
                    },
                );
                if let (Some((sa, len_a, ty_a, chk_a)), Some((sb, len_b, ty_b, chk_b))) = (fast_a, fast_b) {
                    let a_lt_b = bc.value(
                        Type::Bool,
                        Rvalue::BinaryOp { op: BinOp::Lt, lhs: len_a.clone(), rhs: len_b.clone() },
                        span,
                    );
                    let min_len = bc.select_operand(Type::U32, a_lt_b, span, |_| len_a, |_| len_b);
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
                            rhs: min_len,
                        },
                        span,
                    );
                    bc.fork(cond, body, stage_exit_bb, span);
                    bc.cur_block = body;
                    let va = self.clone_place(bc, Place::local(sa).index(i_ml), &ty_a, span);
                    let vb = self.clone_place(bc, Place::local(sb).index(i_ml), &ty_b, span);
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
                    return true;
                }
                if self.emit_fused_pull_zip(
                    bc,
                    base,
                    &args[0].value,
                    stage_exit_bb,
                    outer_exit_bb,
                    live_drops,
                    span,
                    yield_item,
                ) {
                    return true;
                }
                let Some((buf_a, len_a, ty_a, chk_a)) = self.collect_iter_to_buf(bc, base, outer_exit_bb, span) else {
                    return false;
                };
                let sa = self.buffer_view(bc, Place::local(buf_a), false, span);
                let Some((buf_b, len_b, ty_b, chk_b)) =
                    self.collect_iter_to_buf(bc, &args[0].value, outer_exit_bb, span)
                else {
                    return false;
                };
                let sb = self.buffer_view(bc, Place::local(buf_b), false, span);
                let a_lt_b = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs: len_a.clone(), rhs: len_b.clone() },
                    span,
                );
                let min_len = bc.select_operand(Type::U32, a_lt_b, span, |_| len_a, |_| len_b);
                let i_ml = bc.value_local(Operand::Const(ConstValue::U32(0)), Type::U32, span);
                let head = bc.func.add_block();
                let body = bc.func.add_block();
                let step = bc.func.add_block();
                let zip_done = bc.func.add_block();
                let zip_early = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let cond = bc.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Lt,
                        lhs: Operand::copy_local(i_ml),
                        rhs: min_len,
                    },
                    span,
                );
                bc.fork(cond, body, zip_done, span);
                bc.cur_block = body;
                let va = self.clone_place(bc, Place::local(sa).index(i_ml), &ty_a, span);
                let vb = self.clone_place(bc, Place::local(sb).index(i_ml), &ty_b, span);
                let pair_ty = Type::Tuple(vec![ty_a, ty_b]);
                let pair_chk = Ty::Tuple(vec![chk_a, chk_b]);
                let pair = bc.new_temp(pair_ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(pair),
                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: vec![va, vb] },
                    span,
                });
                let pair_op = self.read_place_op(&bc.func, Place::local(pair));
                live_drops.push(buf_a);
                live_drops.push(buf_b);
                yield_item(self, bc, pair_op, &pair_ty, &pair_chk, step, zip_early, live_drops);
                live_drops.pop();
                live_drops.pop();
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
                bc.cur_block = zip_early;
                bc.terminated = false;
                bc.emit(Statement::Drop { place: Place::local(buf_a), span });
                bc.emit(Statement::Drop { place: Place::local(buf_b), span });
                bc.jumps(outer_exit_bb);
                bc.cur_block = zip_done;
                bc.terminated = false;
                bc.emit(Statement::Drop { place: Place::local(buf_a), span });
                bc.emit(Statement::Drop { place: Place::local(buf_b), span });
                bc.jumps(stage_exit_bb);
                true
            }
            "flat_map" if args.len() == 1 => {
                let mapper = &args[0].value;
                let sub_ret_chk = match &mapper.kind {
                    HirExprKind::Closure { body, .. } => self
                        .check
                        .expr_types
                        .get(&body.id)
                        .map(|t| slime_check::ty::subst_ty(t, &self.type_args)),
                    _ => None,
                };
                let Some(sub_chk) = sub_ret_chk else {
                    return false;
                };
                let inner_elem_chk = match &sub_chk {
                    Ty::VecList(e) | Ty::Array(e, _) | Ty::Slice(e) | Ty::Option(e) => e.as_ref().clone(),
                    _ => return false,
                };
                let inner_elem_ty = self.lower_checked_ty(&inner_elem_chk);
                self.emit_iter_stream(
                    bc,
                    base,
                    stage_exit_bb,
                    outer_exit_bb,
                    borrow_non_copy,
                    live_drops,
                    span,
                    &mut |this, bc, val, ty, _chk, outer_step_bb, outer_item_exit, drops| {
                        let Some(sub_op) = this.eval_iter_closure(bc, mapper, val, ty, span) else {
                            return;
                        };
                        let sub_ty = this.operand_ty(&bc.func, &sub_op);
                        let sub_ml = bc.value_local(sub_op, sub_ty.clone(), span);
                        match &sub_chk {
                            Ty::Option(_) => {
                                let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(sub_ml)), span);
                                let is_some = bc.value(
                                    Type::Bool,
                                    Rvalue::BinaryOp {
                                        op: BinOp::Eq,
                                        lhs: tag,
                                        rhs: Operand::Const(ConstValue::U32(1)),
                                    },
                                    span,
                                );
                                let some_bb = bc.func.add_block();
                                bc.fork(is_some, some_bb, outer_step_bb, span);
                                bc.cur_block = some_bb;
                                let inner_val =
                                    this.read_place_op(&bc.func, Place::local(sub_ml).downcast(1).field(0));
                                yield_item(
                                    this,
                                    bc,
                                    inner_val,
                                    &inner_elem_ty,
                                    &inner_elem_chk,
                                    outer_step_bb,
                                    outer_item_exit,
                                    drops,
                                );
                            }
                            Ty::VecList(_) | Ty::Array(..) | Ty::Slice(_) => {
                                let (storage, len_op) = match &sub_chk {
                                    Ty::VecList(_) => {
                                        let len = bc.value(
                                            Type::U32,
                                            Rvalue::TableLen { table: Place::local(sub_ml) },
                                            span,
                                        );
                                        let view = this.buffer_view(bc, Place::local(sub_ml), false, span);
                                        (view, len)
                                    }
                                    Ty::Array(_, _) => {
                                        let n = match sub_ty {
                                            Type::Array(_, n) => n,
                                            _ => 0,
                                        };
                                        (sub_ml, Operand::Const(ConstValue::U32(n)))
                                    }
                                    _ => {
                                        let len = bc.value(Type::U32, Rvalue::Len(Place::local(sub_ml)), span);
                                        (sub_ml, len)
                                    }
                                };
                                let needs_drop = this.module.type_needs_drop(&sub_ty);
                                let inner_done = bc.func.add_block();
                                let inner_early = if needs_drop {
                                    bc.func.add_block()
                                } else {
                                    outer_item_exit
                                };
                                let mut wrapped = |this: &mut MirLowerCtx<'a>,
                                                   bc: &mut BodyCtx,
                                                   iv: Operand,
                                                   it: &Type,
                                                   ic: &Ty,
                                                   istep: BlockId,
                                                   _iexit: BlockId,
                                                   idrops: &mut Vec<LocalId>| {
                                    yield_item(this, bc, iv, it, ic, istep, inner_early, idrops);
                                };
                                if needs_drop {
                                    drops.push(sub_ml);
                                }
                                this.emit_direct_seq_loop(
                                    bc,
                                    storage,
                                    len_op,
                                    &inner_elem_ty,
                                    &inner_elem_chk,
                                    false,
                                    borrow_non_copy,
                                    inner_done,
                                    inner_early,
                                    drops,
                                    span,
                                    &mut wrapped,
                                );
                                if needs_drop {
                                    drops.pop();
                                }
                                if needs_drop {
                                    bc.cur_block = inner_early;
                                    bc.terminated = false;
                                    bc.emit(Statement::Drop { place: Place::local(sub_ml), span });
                                    bc.jumps(outer_item_exit);
                                }
                                bc.cur_block = inner_done;
                                bc.terminated = false;
                                if needs_drop {
                                    bc.emit(Statement::Drop { place: Place::local(sub_ml), span });
                                }
                                bc.jumps(outer_step_bb);
                            }
                            _ => {}
                        }
                    },
                )
            }
            _ => false,
        }
    }

    fn collect_iter_to_buf(
        &mut self,
        bc: &mut BodyCtx,
        expr: &HirExpr,
        outer_exit_bb: BlockId,
        span: MirSpan,
    ) -> Option<(LocalId, Operand, Type, Ty)> {
        let Some(Ty::Iter(e)) = self.check.expr_types.get(&expr.id).cloned() else {
            return None;
        };
        let elem_chk = slime_check::ty::subst_ty(&e, &self.type_args);
        let elem_ty = self.lower_checked_ty(&elem_chk);
        let (etid, tid) = self.buffer_for_elem(elem_ty.clone());
        let buf = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign {
            place: Place::local(buf),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
            span,
        });
        let collected_bb = bc.func.add_block();
        let mut inner_drops = Vec::new();
        let ok = self.emit_iter_stream(
            bc,
            expr,
            collected_bb,
            outer_exit_bb,
            false,
            &mut inner_drops,
            span,
            &mut |_this, bc, val, _ty, _chk, step_bb, _exit_bb, _drops| {
                let _ = bc.value(
                    Type::Handle(tid),
                    Rvalue::TableInsert { table: Place::local(buf), value: val },
                    span,
                );
                bc.jumps(step_bb);
            },
        );
        if !ok {
            return None;
        }
        bc.cur_block = collected_bb;
        bc.terminated = false;
        let len = bc.value(Type::U32, Rvalue::TableLen { table: Place::local(buf) }, span);
        Some((buf, len, elem_ty, elem_chk))
    }
}
