//! Pure-MIR integer methods: checked/wrapping/saturating arithmetic, byte swaps, and endianness.
use super::*;

fn checked_neg(
    bc: &mut BodyCtx,
    rty: Type,
    source: Option<&Ty>,
    recv: Operand,
    eid: EnumId,
    span: MirSpan,
) -> Operand {
    let invalid = if rty.is_unsigned_int() {
        binary(
            bc,
            Type::Bool,
            BinOp::Ne,
            recv.clone(),
            default_const_for_type(&rty),
            span,
        )
    } else {
        let min = match source {
            Some(Ty::Int(IntTy::I8)) => ConstValue::I32(i8::MIN.into()),
            Some(Ty::Int(IntTy::I16)) => ConstValue::I32(i16::MIN.into()),
            _ if rty == Type::I64 => ConstValue::I64(i64::MIN),
            _ => ConstValue::I32(i32::MIN),
        };
        binary(bc, Type::Bool, BinOp::Eq, recv.clone(), Operand::Const(min), span)
    };
    bc.select_operand(
        Type::Enum(eid),
        invalid,
        span,
        |bc| {
            bc.value(
                Type::Enum(eid),
                Rvalue::Aggregate {
                    kind: AggregateKind::Enum {
                        enum_id: eid,
                        variant: 0,
                    },
                    operands: vec![],
                },
                span,
            )
        },
        |bc| {
            let value = if rty.is_unsigned_int() {
                default_const_for_type(&rty)
            } else {
                let negated =
                    bc.value(rty, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: recv }, span);
                wrap_to_source_width(bc, source, negated, span)
            };
            bc.value(
                Type::Enum(eid),
                Rvalue::Aggregate {
                    kind: AggregateKind::Enum {
                        enum_id: eid,
                        variant: 1,
                    },
                    operands: vec![value],
                },
                span,
            )
        },
    )
}

pub(super) fn swap_bytes(
    bc: &mut BodyCtx,
    source: Option<&Ty>,
    ty: Type,
    x: Operand,
    span: MirSpan,
) -> Operand {
    let width = narrow_width(source).unwrap_or_else(|| ty.int_bit_width().expect("integer"));
    if width == 8 {
        return x;
    }
    let (u, uval) = unsigned(bc, &ty, x, span);
    let swapped = match width {
        16 => {
            let m = binary(bc, Type::U32, BinOp::BitAnd, uval, word(0xffff), span);
            let lo_m = binary(bc, Type::U32, BinOp::BitAnd, m.clone(), word(0xff), span);
            let lo = binary(bc, Type::U32, BinOp::Shl, lo_m, word(8), span);
            let hi_s = binary(bc, Type::U32, BinOp::Shr, m, word(8), span);
            let hi = binary(bc, Type::U32, BinOp::BitAnd, hi_s, word(0xff), span);
            binary(bc, Type::U32, BinOp::BitOr, lo, hi, span)
        }
        32 => {
            let m0 = binary(bc, Type::U32, BinOp::BitAnd, uval.clone(), word(0x0000_00ff), span);
            let b0 = binary(bc, Type::U32, BinOp::Shl, m0, word(24), span);
            let m1 = binary(bc, Type::U32, BinOp::BitAnd, uval.clone(), word(0x0000_ff00), span);
            let b1 = binary(bc, Type::U32, BinOp::Shl, m1, word(8), span);
            let s2 = binary(bc, Type::U32, BinOp::Shr, uval.clone(), word(8), span);
            let b2 = binary(bc, Type::U32, BinOp::BitAnd, s2, word(0x0000_ff00), span);
            let s3 = binary(bc, Type::U32, BinOp::Shr, uval, word(24), span);
            let b3 = binary(bc, Type::U32, BinOp::BitAnd, s3, word(0x0000_00ff), span);
            let lo = binary(bc, Type::U32, BinOp::BitOr, b0, b1, span);
            let hi = binary(bc, Type::U32, BinOp::BitOr, b2, b3, span);
            binary(bc, Type::U32, BinOp::BitOr, lo, hi, span)
        }
        64 => {
            let mut acc: Option<Operand> = None;
            for i in 0u32..8 {
                let shift = (7 - 2 * i as i32).unsigned_abs() * 8;
                let mask = Operand::Const(ConstValue::U64(0xffu64 << (i * 8)));
                let byte = if i < 4 {
                    let masked = binary(bc, Type::U64, BinOp::BitAnd, uval.clone(), mask, span);
                    binary(bc, Type::U64, BinOp::Shl, masked, word(shift), span)
                } else {
                    let shifted = binary(bc, Type::U64, BinOp::Shr, uval.clone(), word(shift), span);
                    let dst_mask = Operand::Const(ConstValue::U64(0xffu64 << ((7 - i) * 8)));
                    binary(bc, Type::U64, BinOp::BitAnd, shifted, dst_mask, span)
                };
                acc = Some(match acc {
                    Some(prev) => binary(bc, Type::U64, BinOp::BitOr, prev, byte, span),
                    None => byte,
                });
            }
            acc.expect("8 bytes")
        }
        _ => unreachable!("integer width {width}"),
    };
    let _ = u;
    let signed = match ty {
        Type::I32 => emit_cast(bc, CastKind::U32ToI32Wrap, swapped, ty, span),
        Type::I64 => emit_cast(bc, CastKind::U64ToI64Wrap, swapped, ty, span),
        _ => swapped,
    };
    wrap_to_source_width(bc, source, signed, span)
}

pub(super) fn to_bytes(
    bc: &mut BodyCtx,
    source: Option<&Ty>,
    ty: Type,
    x: Operand,
    big_endian: bool,
    span: MirSpan,
) -> Operand {
    let width = narrow_width(source).unwrap_or_else(|| ty.int_bit_width().expect("integer"));
    let bytes = width / 8;
    let (u, uval) = unsigned(bc, &ty, x, span);
    let mut operands = Vec::with_capacity(bytes as usize);
    for i in 0..bytes {
        let shift = if big_endian { (bytes - 1 - i) * 8 } else { i * 8 };
        let shifted = if shift == 0 {
            uval.clone()
        } else {
            binary(bc, u.clone(), BinOp::Shr, uval.clone(), word(shift), span)
        };
        let byte = if u == Type::U64 {
            let masked = binary(
                bc,
                Type::U64,
                BinOp::BitAnd,
                shifted,
                Operand::Const(ConstValue::U64(0xff)),
                span,
            );
            emit_cast(bc, CastKind::U64ToU32Checked, masked, Type::U32, span)
        } else {
            binary(bc, Type::U32, BinOp::BitAnd, shifted, word(0xff), span)
        };
        operands.push(byte);
    }
    bc.value(
        Type::Array(Box::new(Type::U32), bytes),
        Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands,
        },
        span,
    )
}

impl MirLowerCtx<'_> {
    pub(crate) fn lower_from_bytes(
        &mut self,
        bc: &mut BodyCtx,
        dst: IntTy,
        arg: &HirExpr,
        big_endian: bool,
        span: MirSpan,
    ) -> Operand {
        let target = self.lower_checked_ty(&Ty::Int(dst));
        let width = narrow_width(Some(&Ty::Int(dst)))
            .unwrap_or_else(|| target.int_bit_width().expect("integer"));
        let bytes = width / 8;
        let arr_ty = Type::Array(Box::new(Type::U32), bytes);
        let bytes_op = self.lower_expr(bc, arg);
        let arr_local = bc.value_local(bytes_op, arr_ty.clone(), span);
        let u_ty = if width == 64 { Type::U64 } else { Type::U32 };
        let mut acc: Option<Operand> = None;
        for i in 0..bytes {
            let place = vectors::lane(Place::local(arr_local), &arr_ty, i, bc, span);
            let raw = self.read_place_op(&bc.func, place);
            let masked = binary(bc, Type::U32, BinOp::BitAnd, raw, word(0xff), span);
            let widened = if u_ty == Type::U64 {
                emit_cast(bc, CastKind::U32ToU64, masked, Type::U64, span)
            } else {
                masked
            };
            let shift = if big_endian { (bytes - 1 - i) * 8 } else { i * 8 };
            let lane_val = if shift == 0 {
                widened
            } else {
                binary(bc, u_ty.clone(), BinOp::Shl, widened, word(shift), span)
            };
            acc = Some(match acc {
                Some(prev) => binary(bc, u_ty.clone(), BinOp::BitOr, prev, lane_val, span),
                None => lane_val,
            });
        }
        let acc = acc.unwrap_or_else(|| default_const_for_type(&u_ty));
        let signed = match target {
            Type::I32 => emit_cast(bc, CastKind::U32ToI32Wrap, acc, target, span),
            Type::I64 => emit_cast(bc, CastKind::U64ToI64Wrap, acc, target, span),
            _ => acc,
        };
        wrap_to_source_width(bc, Some(&Ty::Int(dst)), signed, span)
    }

    pub(crate) fn lower_int_method(
        &mut self,
        bc: &mut BodyCtx,
        method: &str,
        base: &HirExpr,
        recv: Operand,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let rty = self.operand_ty(&bc.func, &recv);
        if !rty.is_int() {
            return None;
        }
        let source = self.check.expr_types.get(&base.id);
        match method {
            "swap_bytes" if args.is_empty() => Some(swap_bytes(bc, source, rty, recv, span)),
            "to_le_bytes" | "to_be_bytes" if args.is_empty() => {
                Some(to_bytes(bc, source, rty, recv, method == "to_be_bytes", span))
            }
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add"
            | "saturating_sub" | "saturating_mul" => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let op = match method {
                    "wrapping_add" => BinOp::WrapAdd,
                    "wrapping_sub" => BinOp::WrapSub,
                    "wrapping_mul" => BinOp::WrapMul,
                    "saturating_add" => BinOp::SatAdd,
                    "saturating_sub" => BinOp::SatSub,
                    _ => BinOp::SatMul,
                };
                let result = bc.value(rty.clone(), Rvalue::BinaryOp { op, lhs, rhs }, span);
                if method.starts_with("wrapping_") {
                    return Some(wrap_to_source_width(bc, source, result, span));
                }
                let (min, max) = match source {
                    Some(Ty::Int(IntTy::U8)) => (ConstValue::U32(0), ConstValue::U32(u8::MAX.into())),
                    Some(Ty::Int(IntTy::U16)) => {
                        (ConstValue::U32(0), ConstValue::U32(u16::MAX.into()))
                    }
                    Some(Ty::Int(IntTy::I8)) => {
                        (ConstValue::I32(i8::MIN.into()), ConstValue::I32(i8::MAX.into()))
                    }
                    Some(Ty::Int(IntTy::I16)) => {
                        (ConstValue::I32(i16::MIN.into()), ConstValue::I32(i16::MAX.into()))
                    }
                    _ => return Some(result),
                };
                Some(emit_clamp(
                    bc,
                    rty,
                    result,
                    Operand::Const(min),
                    Operand::Const(max),
                    span,
                ))
            }
            "wrapping_shl" | "wrapping_shr" => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let count = self.lower_expr(bc, &args[0].value);
                let bits = narrow_width(source)
                    .unwrap_or_else(|| rty.int_bit_width().expect("integer"));
                let masked = bc.value(
                    Type::U32,
                    Rvalue::BinaryOp {
                        op: BinOp::BitAnd,
                        lhs: count,
                        rhs: Operand::Const(ConstValue::U32(bits - 1)),
                    },
                    span,
                );
                let op = if method == "wrapping_shl" {
                    BinOp::Shl
                } else {
                    BinOp::Shr
                };
                let result = bc.value(rty, Rvalue::BinaryOp { op, lhs, rhs: masked }, span);
                Some(wrap_to_source_width(bc, source, result, span))
            }
            "wrapping_neg" => {
                let result =
                    bc.value(rty, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: recv }, span);
                Some(wrap_to_source_width(bc, source, result, span))
            }
            "checked_neg" => {
                let eid = self.ensure_option_enum(rty.clone());
                Some(checked_neg(bc, rty, source, recv, eid, span))
            }
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem" => {
                let lhs = bc.value(rty.clone(), Rvalue::Use(recv), span);
                let rhs = self.lower_expr(bc, &args[0].value);
                let eid = self.ensure_option_enum(rty.clone());
                let (value, invalid) =
                    emit_fallible_integer(bc, method, rty, source, lhs, rhs, span);
                let narrow = wrap_to_source_width(bc, source, value.clone(), span);
                let invalid = if narrow == value {
                    invalid
                } else {
                    bc.select_operand(
                        Type::Bool,
                        invalid,
                        span,
                        |_| Operand::Const(ConstValue::Bool(true)),
                        |bc| {
                            bc.value(
                                Type::Bool,
                                Rvalue::BinaryOp {
                                    op: BinOp::Ne,
                                    lhs: narrow,
                                    rhs: value.clone(),
                                },
                                span,
                            )
                        },
                    )
                };
                Some(bc.select_operand(
                    Type::Enum(eid),
                    invalid,
                    span,
                    |bc| {
                        bc.value(
                            Type::Enum(eid),
                            Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 0,
                                },
                                operands: vec![],
                            },
                            span,
                        )
                    },
                    |bc| {
                        bc.value(
                            Type::Enum(eid),
                            Rvalue::Aggregate {
                                kind: AggregateKind::Enum {
                                    enum_id: eid,
                                    variant: 1,
                                },
                                operands: vec![value],
                            },
                            span,
                        )
                    },
                ))
            }
            _ => None,
        }
    }
}
