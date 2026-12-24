//! Preserve the declared bit width when MIR uses a wider carrier.
use super::*;

fn word(n: u32) -> Operand {
    Operand::Const(ConstValue::U32(n))
}

fn binary(
    bc: &mut BodyCtx,
    ty: Type,
    op: BinOp,
    lhs: Operand,
    rhs: Operand,
    span: MirSpan,
) -> Operand {
    bc.value(ty, Rvalue::BinaryOp { op, lhs, rhs }, span)
}

fn unsigned(bc: &mut BodyCtx, ty: &Type, x: Operand, span: MirSpan) -> (Type, Operand) {
    match ty {
        Type::I32 => (
            Type::U32,
            emit_cast(bc, CastKind::I32ToU32Wrap, x, Type::U32, span),
        ),
        Type::I64 => (
            Type::U64,
            emit_cast(bc, CastKind::I64ToU64Wrap, x, Type::U64, span),
        ),
        _ => (ty.clone(), x),
    }
}

pub(super) fn bits(
    bc: &mut BodyCtx,
    method: &str,
    source: Option<&Ty>,
    ty: Type,
    x: Operand,
    count: Option<Operand>,
    span: MirSpan,
) -> Operand {
    let width = narrow_width(source).unwrap_or_else(|| ty.int_bit_width().expect("integer"));
    let (u, mut x) = unsigned(bc, &ty, x, span);
    if width < 32 {
        x = binary(
            bc,
            Type::U32,
            BinOp::BitAnd,
            x,
            word((1 << width) - 1),
            span,
        );
    }
    if let Some(count) = count {
        // Both shifts must remain valid when the rotation is zero.
        let k = binary(bc, Type::U32, BinOp::BitAnd, count, word(width - 1), span);
        let neg = binary(bc, Type::U32, BinOp::WrapSub, word(0), k.clone(), span);
        let other = binary(bc, Type::U32, BinOp::BitAnd, neg, word(width - 1), span);
        let (a, b) = if method == "rotate_left" {
            (k, other)
        } else {
            (other, k)
        };
        let l = binary(bc, u.clone(), BinOp::Shl, x.clone(), a, span);
        let r = binary(bc, u.clone(), BinOp::Shr, x, b, span);
        let result = binary(bc, u, BinOp::BitOr, l, r, span);
        let signed = match ty {
            Type::I32 => emit_cast(bc, CastKind::U32ToI32Wrap, result, ty, span),
            Type::I64 => emit_cast(bc, CastKind::U64ToI64Wrap, result, ty, span),
            _ => result,
        };
        return wrap_to_source_width(bc, source, signed, span);
    }
    let op = match method {
        "leading_zeros" => UnOp::LeadingZeros,
        "trailing_zeros" => UnOp::TrailingZeros,
        _ => UnOp::CountOnes,
    };
    if width < 32 && op == UnOp::TrailingZeros {
        // A sentinel above the high bit gives zero exactly 'width' trailing zeros.
        x = binary(bc, Type::U32, BinOp::BitOr, x, word(1 << width), span);
    }
    let n = bc.value(u, Rvalue::UnaryOp { op, operand: x }, span);
    if width == 64 {
        emit_cast(bc, CastKind::U64ToU32Checked, n, Type::U32, span)
    } else if width < 32 && op == UnOp::LeadingZeros {
        binary(bc, Type::U32, BinOp::CheckedSub, n, word(32 - width), span)
    } else {
        n
    }
}

pub(super) fn byte(bc: &mut BodyCtx, ty: Type, x: Operand, clamp: bool, span: MirSpan) -> Operand {
    if ty.is_float() {
        let bounded = if clamp {
            emit_clamp(
                bc,
                ty.clone(),
                x,
                float_const(&ty, 0.0),
                float_const(&ty, 255.0),
                span,
            )
        } else {
            binary(
                bc,
                ty.clone(),
                BinOp::FRem,
                x,
                float_const(&ty, 256.0),
                span,
            )
        };
        let int = if ty == Type::F64 {
            emit_cast(bc, CastKind::F64ToI64Checked, bounded, Type::I64, span)
        } else {
            emit_cast(bc, CastKind::F32ToI32Checked, bounded, Type::I32, span)
        };
        return byte(
            bc,
            if ty == Type::F64 {
                Type::I64
            } else {
                Type::I32
            },
            int,
            false,
            span,
        );
    }
    let value = if clamp {
        let max = match ty {
            Type::I32 => ConstValue::I32(255),
            Type::I64 => ConstValue::I64(255),
            Type::U64 => ConstValue::U64(255),
            _ => ConstValue::U32(255),
        };
        emit_clamp(
            bc,
            ty.clone(),
            x,
            default_const_for_type(&ty),
            Operand::Const(max),
            span,
        )
    } else {
        x
    };
    let (u, x) = unsigned(bc, &ty, value, span);
    if u == Type::U64 {
        let masked = binary(
            bc,
            u,
            BinOp::BitAnd,
            x,
            Operand::Const(ConstValue::U64(255)),
            span,
        );
        emit_cast(bc, CastKind::U64ToU32Checked, masked, Type::U32, span)
    } else {
        binary(bc, u, BinOp::BitAnd, x, word(255), span)
    }
}

impl MirLowerCtx<'_> {
    pub(super) fn try_integer(
        &mut self,
        bc: &mut BodyCtx,
        arg: &HirExpr,
        dst: &Ty,
        span: MirSpan,
    ) -> Operand {
        let target = self.lower_checked_ty(dst);
        let width =
            narrow_width(Some(dst)).unwrap_or_else(|| target.int_bit_width().expect("integer"));
        let id = self.ensure_option_enum(target.clone());
        let input = self.lower_expr(bc, arg);
        let src = self.operand_ty(&bc.func, &input);
        let x = match src {
            Type::I32 => emit_cast(bc, CastKind::I32ToI64, input, Type::I64, span),
            Type::U32 => emit_cast(bc, CastKind::U32ToU64, input, Type::U64, span),
            _ => bc.value(src.clone(), Rvalue::Use(input), span),
        };
        // Compare before changing signedness. Neither failed conversion nor a
        // discarded branch may trap, even across the i64/u64 boundary.
        let signed = target.is_signed_int();
        let max = u64::MAX >> (64 - width + u32::from(signed));
        let fits = if src.is_signed_int() {
            let lower = if signed { !max as i64 } else { 0 };
            let upper = max.min(i64::MAX as u64) as i64;
            let lo = binary(
                bc,
                Type::Bool,
                BinOp::Ge,
                x.clone(),
                Operand::Const(ConstValue::I64(lower)),
                span,
            );
            let hi = binary(
                bc,
                Type::Bool,
                BinOp::Le,
                x.clone(),
                Operand::Const(ConstValue::I64(upper)),
                span,
            );
            binary(bc, Type::Bool, BinOp::And, lo, hi, span)
        } else {
            binary(
                bc,
                Type::Bool,
                BinOp::Le,
                x.clone(),
                Operand::Const(ConstValue::U64(max)),
                span,
            )
        };
        let option = |bc: &mut BodyCtx, variant, operands| {
            bc.value(
                Type::Enum(id),
                Rvalue::Aggregate {
                    kind: AggregateKind::Enum {
                        enum_id: id,
                        variant,
                    },
                    operands,
                },
                span,
            )
        };
        bc.select_operand(
            Type::Enum(id),
            fits,
            span,
            |bc| {
                let value = match (src.is_signed_int(), signed) {
                    (true, false) => emit_cast(bc, CastKind::I64ToU64Checked, x, Type::U64, span),
                    (false, true) => emit_cast(bc, CastKind::U64ToI64Checked, x, Type::I64, span),
                    _ => x,
                };
                let value = match target {
                    Type::I32 => emit_cast(bc, CastKind::I64ToI32Checked, value, target, span),
                    Type::U32 => emit_cast(bc, CastKind::U64ToU32Checked, value, target, span),
                    _ => value,
                };
                option(bc, 1, vec![value])
            },
            |bc| option(bc, 0, vec![]),
        )
    }
}
