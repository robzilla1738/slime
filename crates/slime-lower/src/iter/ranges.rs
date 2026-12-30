//! A range carries its first element, wrapping stride, remaining advances,
//! and a nonempty flag. Counting advances lets 0u64..=u64::MAX fit in u64.
use super::*;

pub(super) fn range_type(elem: Type) -> Type {
    Type::Tuple(vec![elem, Type::U64, Type::U64, Type::Bool])
}

fn word(x: u64) -> Operand {
    Operand::Const(ConstValue::U64(x))
}

struct RangeValue {
    ty: Type,
    first: Operand,
    stride: Operand,
    advances: Operand,
    nonempty: Operand,
}

impl RangeValue {
    fn store(self, bc: &mut BodyCtx, span: MirSpan) -> Operand {
        bc.value(
            range_type(self.ty),
            Rvalue::Aggregate {
                kind: AggregateKind::Tuple,
                operands: vec![self.first, self.stride, self.advances, self.nonempty],
            },
            span,
        )
    }
}

impl BodyCtx {
    fn range_word(&mut self, op: BinOp, lhs: Operand, rhs: Operand, span: MirSpan) -> Operand {
        self.value(Type::U64, Rvalue::BinaryOp { op, lhs, rhs }, span)
    }
    fn range_bits(&mut self, ty: &Type, x: Operand, span: MirSpan) -> Operand {
        match ty {
            Type::U64 => x,
            Type::U32 => emit_cast(self, CastKind::U32ToU64, x, Type::U64, span),
            Type::I32 => {
                let wide = emit_cast(self, CastKind::I32ToI64, x, Type::I64, span);
                emit_cast(self, CastKind::I64ToU64Wrap, wide, Type::U64, span)
            }
            _ => emit_cast(self, CastKind::I64ToU64Wrap, x, Type::U64, span),
        }
    }
    // Distances are computed in the unsigned ring, including when endpoints
    // straddle zero. This runs only for values already inside the range.
    fn range_offset(&mut self, ty: &Type, x: Operand, offset: Operand, span: MirSpan) -> Operand {
        let start = self.range_bits(ty, x, span);
        let bits = self.range_word(BinOp::WrapAdd, start, offset, span);
        if *ty == Type::U64 {
            return bits;
        }
        let signed = emit_cast(self, CastKind::U64ToI64Wrap, bits, Type::I64, span);
        if *ty == Type::I64 {
            return signed;
        }
        let narrow = emit_cast(self, CastKind::I64ToI32Trunc, signed, Type::I32, span);
        if *ty == Type::I32 {
            narrow
        } else {
            emit_cast(self, CastKind::I32ToU32Wrap, narrow, Type::U32, span)
        }
    }
}

impl MirLowerCtx<'_> {
    pub(super) fn range_literal(
        &mut self,
        bc: &mut BodyCtx,
        lo: &HirExpr,
        hi: &HirExpr,
        inclusive: bool,
        span: MirSpan,
    ) -> Operand {
        let lo = self.lower_expr(bc, lo);
        let ty = self.operand_ty(&bc.func, &lo);
        let first = bc.value(ty.clone(), Rvalue::Use(lo), span);
        let end = self.lower_expr(bc, hi);
        let nonempty = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: if inclusive { BinOp::Le } else { BinOp::Lt },
                lhs: first.clone(),
                rhs: end.clone(),
            },
            span,
        );
        let a = bc.range_bits(&ty, first.clone(), span);
        let b = bc.range_bits(&ty, end, span);
        let distance = bc.range_word(BinOp::WrapSub, b, a, span);
        let advances = if inclusive {
            distance
        } else {
            bc.range_word(BinOp::WrapSub, distance, word(1), span)
        };
        RangeValue {
            ty,
            first,
            stride: word(1),
            advances,
            nonempty,
        }
        .store(bc, span)
    }

    fn read_range(&mut self, bc: &mut BodyCtx, expr: &HirExpr, span: MirSpan) -> RangeValue {
        let value = self.lower_expr(bc, expr);
        let ty = self.operand_ty(&bc.func, &value);
        let tmp = bc.new_temp(ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::Use(value),
            span,
        });
        let part = |i| Operand::Copy(Place::local(tmp).field(i));
        RangeValue {
            ty: self.operand_ty(&bc.func, &part(0)),
            first: part(0),
            stride: part(1),
            advances: part(2),
            nonempty: part(3),
        }
    }

    pub(super) fn adapt_range(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        step: Option<&HirExpr>,
        span: MirSpan,
    ) -> Operand {
        let mut r = self.read_range(bc, base, span);
        if let Some(arg) = step {
            let step = self.lower_expr(bc, arg);
            let ty = self.operand_ty(&bc.func, &step);
            let positive = bc.value(
                Type::Bool,
                Rvalue::BinaryOp {
                    op: BinOp::Gt,
                    lhs: step.clone(),
                    rhs: default_const_for_type(&ty),
                },
                span,
            );
            bc.emit(Statement::Assert {
                cond: positive,
                code: TrapCode::InvalidRefinement,
                span,
            });
            let step = bc.range_bits(&ty, step, span);
            r.advances = bc.range_word(BinOp::CheckedDiv, r.advances, step.clone(), span);
            r.stride = bc.range_word(BinOp::WrapMul, r.stride, step, span);
        } else {
            let offset = bc.range_word(BinOp::WrapMul, r.stride.clone(), r.advances.clone(), span);
            r.first = bc.range_offset(&r.ty, r.first, offset, span);
            r.stride = bc.range_word(BinOp::WrapSub, word(0), r.stride, span);
        }
        r.store(bc, span)
    }

    pub(super) fn stored_range_loop(
        &mut self,
        bc: &mut BodyCtx,
        label: Option<&str>,
        pattern: &HirPattern,
        iter: &HirExpr,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let r = self.read_range(bc, iter, span);
        let current = bc.new_temp(r.ty.clone(), span);
        let remaining = bc.new_temp(Type::U64, span);
        for (local, value) in [(current, r.first), (remaining, r.advances)] {
            bc.emit(Statement::Assign {
                place: Place::local(local),
                rvalue: Rvalue::Use(value),
                span,
            });
        }
        let visit = bc.func.add_block();
        let step = bc.func.add_block();
        let next = bc.func.add_block();
        let exit = bc.func.add_block();
        bc.func
            .block_mut(bc.cur_block)
            .set_term(Terminator::Branch {
                cond: r.nonempty,
                then_block: visit,
                else_block: exit,
                span,
            });
        bc.cur_block = visit;
        bc.terminated = false;
        self.bind_pattern_mir(bc, Place::local(current), &r.ty, pattern, span);
        bc.loop_stack.push(LoopFrame::new(label.map(str::to_owned), exit, step, None));
        self.lower_block(bc, body);
        bc.loop_stack.pop();
        if !bc.terminated {
            bc.func
                .block_mut(bc.cur_block)
                .set_term(Terminator::Goto(step));
        }
        bc.cur_block = step;
        bc.terminated = false;
        let more = bc.value(
            Type::Bool,
            Rvalue::BinaryOp {
                op: BinOp::Ne,
                lhs: Operand::copy_local(remaining),
                rhs: word(0),
            },
            span,
        );
        bc.func.block_mut(step).set_term(Terminator::Branch {
            cond: more,
            then_block: next,
            else_block: exit,
            span,
        });
        bc.cur_block = next;
        let value = bc.range_offset(&r.ty, Operand::copy_local(current), r.stride, span);
        bc.emit(Statement::Assign {
            place: Place::local(current),
            rvalue: Rvalue::Use(value),
            span,
        });
        bc.emit(Statement::Assign {
            place: Place::local(remaining),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapSub,
                lhs: Operand::copy_local(remaining),
                rhs: word(1),
            },
            span,
        });
        bc.func.block_mut(next).set_term(Terminator::Goto(visit));
        bc.cur_block = exit;
        Operand::Const(ConstValue::Unit)
    }
}
