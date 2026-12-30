//! Preserve the declared bit width when MIR uses a wider carrier.
use super::*;
pub(crate) mod bigint;
pub(crate) mod decimal;
pub(crate) mod half_float;
pub(crate) mod int_methods;
pub(crate) mod ops;
pub(crate) mod wide128;
pub(crate) mod wide128_methods;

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

/// Convert between the four MIR carriers and preserve narrow source-level widths.
pub(super) fn integer_cast(
    bc: &mut BodyCtx,
    mut value: Operand,
    src: Type,
    target: Type,
    dst: IntTy,
    mode: slime_check::ty::IntConversion,
    span: MirSpan,
) -> Operand {
    use slime_check::ty::IntConversion::{Checked, Saturating, Wrapping};
    use CastKind::*;
    let ty = Ty::Int(dst);
    if mode == Saturating {
        // Intersect the destination limits with the source range *before*
        // changing signedness. In particular u64::MAX cannot pass via i64.
        let limits = |signed: bool, bits: u32| {
            let top = 1i128 << (bits - u32::from(signed));
            (if signed { -top } else { 0 }, top - 1)
        };
        let source = limits(
            src.is_signed_int(),
            src.int_bit_width().expect("integer source"),
        );
        let width = narrow_width(Some(&ty))
            .unwrap_or_else(|| target.int_bit_width().expect("integer target"));
        let (lo, hi) = limits(dst.is_signed(), width);
        if lo > source.0 || hi < source.1 {
            let bound = |n: i128| {
                Operand::Const(match src {
                    Type::I32 => ConstValue::I32(n as i32),
                    Type::U32 => ConstValue::U32(n as u32),
                    Type::I64 => ConstValue::I64(n as i64),
                    Type::U64 => ConstValue::U64(n as u64),
                    _ => unreachable!("integer carrier"),
                })
            };
            value = emit_clamp(
                bc,
                src.clone(),
                value,
                bound(lo.max(source.0)),
                bound(hi.min(source.1)),
                span,
            );
        }
    }
    let wrap = mode == Wrapping;
    let carrier = match (&src, &target) {
        (s, t) if s == t => value,
        (Type::I32, Type::I64) => emit_cast(bc, I32ToI64, value, target, span),
        (Type::U32, Type::I64) => emit_cast(bc, U32ToI64, value, target, span),
        (Type::U32, Type::U64) => emit_cast(bc, U32ToU64, value, target, span),
        (Type::I32, Type::U64) => {
            let wide = emit_cast(bc, I32ToI64, value, Type::I64, span);
            emit_cast(
                bc,
                if wrap { I64ToU64Wrap } else { I64ToU64Checked },
                wide,
                target,
                span,
            )
        }
        (Type::U64, Type::I64) => emit_cast(
            bc,
            if wrap { U64ToI64Wrap } else { U64ToI64Checked },
            value,
            target,
            span,
        ),
        (Type::I64, Type::U64) => emit_cast(
            bc,
            if wrap { I64ToU64Wrap } else { I64ToU64Checked },
            value,
            target,
            span,
        ),
        (Type::U32, Type::I32) => emit_cast(
            bc,
            if wrap { U32ToI32Wrap } else { U32ToI32Checked },
            value,
            target,
            span,
        ),
        (Type::I32, Type::U32) => emit_cast(
            bc,
            if wrap { I32ToU32Wrap } else { I32ToU32Checked },
            value,
            target,
            span,
        ),
        (Type::I64 | Type::U64, Type::I32 | Type::U32) if wrap => {
            let signed = if src == Type::U64 {
                emit_cast(bc, U64ToI64Wrap, value, Type::I64, span)
            } else {
                value
            };
            let low = emit_cast(bc, I64ToI32Trunc, signed, Type::I32, span);
            if target == Type::U32 {
                emit_cast(bc, I32ToU32Wrap, low, target, span)
            } else {
                low
            }
        }
        (Type::I64 | Type::U64, Type::I32) => {
            let signed = if src == Type::U64 {
                emit_cast(bc, U64ToI64Checked, value, Type::I64, span)
            } else {
                value
            };
            emit_cast(bc, I64ToI32Checked, signed, target, span)
        }
        (Type::I64 | Type::U64, Type::U32) => {
            let unsigned = if src == Type::I64 {
                emit_cast(bc, I64ToU64Checked, value, Type::U64, span)
            } else {
                value
            };
            emit_cast(bc, U64ToU32Checked, unsigned, target, span)
        }
        _ => unreachable!("integer carriers"),
    };
    match mode {
        Checked => check_source_width(bc, Some(&ty), carrier, span),
        Wrapping => wrap_to_source_width(bc, Some(&ty), carrier, span),
        Saturating => carrier,
    }
}
