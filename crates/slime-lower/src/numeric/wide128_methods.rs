//! Instance/static methods for `i128`/`u128`, plus `Wrapping<T>` and `Saturating<T>` lowering.
use super::wide128::{is_wide128_ty, pack_w128, u64_c, unpack_w128, w128_lt};
use super::*;

pub(crate) fn assign_to_binary(op: AssignOp) -> Option<BinaryOp> {
    Some(match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::RemAssign => BinaryOp::Rem,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::Assign => return None,
    })
}

impl MirLowerCtx<'_> {
    pub(crate) fn lower_numeric_static(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_hir_id: HirId,
        span: MirSpan,
    ) -> Option<Operand> {
        let Some(Ty::TypeRef(inner)) = self.check.expr_types.get(&base.id).cloned() else {
            return None;
        };
        if method == "try_from" && args.len() == 1 {
            if let Some(Ty::Option(dst)) = self.check.expr_types.get(&call_hir_id).cloned() {
                if let Ty::Int(ity) = *dst {
                    if matches!(ity, IntTy::I128 | IntTy::U128) {
                        return Some(self.lower_w128_try_from(bc, &args[0].value, ity, span));
                    }
                    return Some(self.try_integer(bc, &args[0].value, &dst, span));
                }
            }
        }
        if matches!(method, "from_le_bytes" | "from_be_bytes") && args.len() == 1 {
            if let Some(Ty::Int(dst)) = self.check.expr_types.get(&call_hir_id).cloned() {
                if matches!(dst, IntTy::I128 | IntTy::U128) {
                    return Some(self.w128_from_bytes(bc, &args[0].value, method == "from_be_bytes", span));
                }
                return Some(self.lower_from_bytes(bc, dst, &args[0].value, method == "from_be_bytes", span));
            }
        }
        if matches!(inner.as_ref(), Ty::Wrapping(_) | Ty::Saturating(_))
            && method == "new"
            && args.len() == 1
        {
            return Some(self.lower_expr(bc, &args[0].value));
        }
        if matches!(inner.as_ref(), Ty::Decimal) {
            return self.lower_decimal_static(bc, method, args, span);
        }
        if matches!(inner.as_ref(), Ty::BigInt) {
            return self.lower_bigint_static(bc, method, args, span);
        }
        None
    }

    pub(crate) fn lower_numeric_instance(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let ty = self.check.expr_types.get(&base.id)?.clone();
        if matches!(ty, Ty::Wrapping(_) | Ty::Saturating(_)) && method == "value" && args.is_empty() {
            return Some(self.lower_expr(bc, base));
        }
        if ty == Ty::Decimal {
            let recv = self.lower_expr(bc, base);
            return Some(
                self.lower_decimal_method(bc, method, recv, args, span)
                    .unwrap_or_else(|| self.unsupported_value(span, &format!("unsupported Decimal method `{method}`"))),
            );
        }
        if ty == Ty::BigInt {
            let recv_p = self.materialize_place(bc, base, false, span);
            return Some(
                self.lower_bigint_method_p(bc, method, &recv_p, args, span)
                    .unwrap_or_else(|| self.unsupported_value(span, &format!("unsupported BigInt method `{method}`"))),
            );
        }
        if let Some(signed) = super::wide128::is_wide128_ty(Some(&ty)) {
            let recv = self.lower_expr(bc, base);
            return Some(
                self.lower_wide128_method(bc, signed, method, recv, args, span)
                    .unwrap_or_else(|| self.unsupported_value(span, &format!("unsupported 128-bit method `{method}`"))),
            );
        }
        if let Some(is_bf16) = super::half_float::is_half_ty(Some(&ty)) {
            let recv = self.lower_expr(bc, base);
            return Some(
                self.lower_half_method(bc, is_bf16, method, recv, args, span)
                    .unwrap_or_else(|| self.unsupported_value(span, &format!("unsupported half-float method `{method}`"))),
            );
        }
        None
    }

    pub(crate) fn w128_from_scalar(
        &mut self,
        bc: &mut BodyCtx,
        x: Operand,
        src_ty: Type,
        dst_signed: bool,
        mode: slime_check::ty::IntConversion,
        span: MirSpan,
    ) -> Operand {
        use slime_check::ty::IntConversion::{Saturating, Wrapping};
        let sid = self.ensure_wide128_struct();
        let src_signed = src_ty.is_signed_int();
        let (x64, is_neg) = match src_ty {
            Type::I32 => {
                let wide = emit_cast(bc, CastKind::I32ToI64, x, Type::I64, span);
                let neg = binary(bc, Type::Bool, BinOp::Lt, wide.clone(), Operand::Const(ConstValue::I64(0)), span);
                (emit_cast(bc, CastKind::I64ToU64Wrap, wide, Type::U64, span), neg)
            }
            Type::U32 => (emit_cast(bc, CastKind::U32ToU64, x, Type::U64, span), Operand::Const(ConstValue::Bool(false))),
            Type::I64 => {
                let neg = binary(bc, Type::Bool, BinOp::Lt, x.clone(), Operand::Const(ConstValue::I64(0)), span);
                (emit_cast(bc, CastKind::I64ToU64Wrap, x, Type::U64, span), neg)
            }
            Type::U64 => (x, Operand::Const(ConstValue::Bool(false))),
            _ => return self.unsupported_value(span, "unsupported cast to 128-bit integer"),
        };
        if !dst_signed && src_signed {
            if mode == Saturating {
                return bc.select_operand(
                    Type::Struct(sid),
                    is_neg,
                    span,
                    |bc| self.w128_const(bc, 0, span),
                    |bc| pack_w128(bc, sid, x64.clone(), u64_c(0), span),
                );
            }
            if mode != Wrapping {
                trap_on_overflow(bc, is_neg.clone(), span);
            }
        }
        let hi = if src_signed {
            bc.select_operand(Type::U64, is_neg, span, |_| u64_c(u64::MAX), |_| u64_c(0))
        } else {
            u64_c(0)
        };
        pack_w128(bc, sid, x64, hi, span)
    }

    pub(crate) fn w128_to_scalar(
        &mut self,
        bc: &mut BodyCtx,
        x: Operand,
        src_signed: bool,
        dst: IntTy,
        mode: slime_check::ty::IntConversion,
        span: MirSpan,
    ) -> Operand {
        use slime_check::ty::IntConversion::{Checked, Saturating, Wrapping};
        let sid = self.ensure_wide128_struct();
        let target = self.lower_checked_ty(&Ty::Int(dst));
        let dst_signed = dst.is_signed();
        let (lo, hi) = unpack_w128(self, bc, sid, x.clone(), span);

        if matches!(dst, IntTy::I128 | IntTy::U128) {
            if src_signed == dst_signed || mode == Wrapping {
                return x;
            }
            let hi_neg = binary(bc, Type::Bool, BinOp::Ge, hi, u64_c(0x8000_0000_0000_0000), span);
            if mode == Checked {
                trap_on_overflow(bc, hi_neg, span);
                return x;
            }
            let bound = if dst_signed { i128::MAX as u128 } else { 0u128 };
            let bound_w = self.w128_const(bc, bound, span);
            return bc.select_operand(
                Type::Struct(sid),
                hi_neg,
                span,
                |_| bound_w.clone(),
                |_| x.clone(),
            );
        }

        let width = narrow_width(Some(&Ty::Int(dst)))
            .unwrap_or_else(|| target.int_bit_width().expect("integer"));

        if mode == Wrapping {
            let v64 = if dst_signed {
                emit_cast(bc, CastKind::U64ToI64Wrap, lo, Type::I64, span)
            } else {
                lo
            };
            let narrowed = match target {
                Type::I32 => emit_cast(bc, CastKind::I64ToI32Trunc, v64, Type::I32, span),
                Type::U32 => {
                    let s = emit_cast(bc, CastKind::U64ToI64Wrap, v64, Type::I64, span);
                    let l = emit_cast(bc, CastKind::I64ToI32Trunc, s, Type::I32, span);
                    emit_cast(bc, CastKind::I32ToU32Wrap, l, Type::U32, span)
                }
                _ => v64,
            };
            return wrap_to_source_width(bc, Some(&Ty::Int(dst)), narrowed, span);
        }

        let max_u: u128 = u128::MAX >> (128 - width + u32::from(dst_signed));
        let min_i: i128 = if dst_signed { -(1i128 << (width - 1)) } else { 0 };
        let max_c = self.w128_const(bc, max_u, span);
        let min_c = self.w128_const(bc, min_i as u128, span);
        let too_high = w128_lt(self, bc, sid, max_c, x.clone(), src_signed, span);
        let too_low = if src_signed {
            w128_lt(self, bc, sid, x, min_c, true, span)
        } else {
            Operand::Const(ConstValue::Bool(false))
        };
        let min_ret = Operand::Const(match target {
            Type::I32 => ConstValue::I32(min_i as i32),
            Type::U32 => ConstValue::U32(0),
            Type::I64 => ConstValue::I64(min_i as i64),
            _ => ConstValue::U64(0),
        });
        let max_ret = Operand::Const(match target {
            Type::I32 => ConstValue::I32(max_u as i32),
            Type::U32 => ConstValue::U32(max_u as u32),
            Type::I64 => ConstValue::I64(max_u as i64),
            _ => ConstValue::U64(max_u as u64),
        });
        if mode == Checked {
            let bad = binary(bc, Type::Bool, BinOp::Or, too_low, too_high, span);
            trap_on_overflow(bc, bad, span);
            let v64 = if dst_signed {
                emit_cast(bc, CastKind::U64ToI64Wrap, lo, Type::I64, span)
            } else {
                lo
            };
            return match target {
                Type::I32 => emit_cast(bc, CastKind::I64ToI32Checked, v64, Type::I32, span),
                Type::U32 => emit_cast(bc, CastKind::U64ToU32Checked, v64, Type::U32, span),
                _ => v64,
            };
        }
        let _ = Saturating;
        bc.select_operand(
            target.clone(),
            too_low,
            span,
            |_| min_ret,
            |bc| {
                bc.select_operand(
                    target.clone(),
                    too_high,
                    span,
                    |_| max_ret,
                    |bc| {
                        let v64 = if dst_signed {
                            emit_cast(bc, CastKind::U64ToI64Wrap, lo.clone(), Type::I64, span)
                        } else {
                            lo.clone()
                        };
                        match target {
                            Type::I32 => emit_cast(bc, CastKind::I64ToI32Checked, v64, Type::I32, span),
                            Type::U32 => emit_cast(bc, CastKind::U64ToU32Checked, v64, Type::U32, span),
                            _ => v64,
                        }
                    },
                )
            },
        )
    }

    pub(crate) fn lower_w128_try_from(
        &mut self,
        bc: &mut BodyCtx,
        arg: &HirExpr,
        dst: IntTy,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let eid = self.ensure_option_enum(Type::Struct(sid));
        let val = self.lower_expr(bc, arg);
        let src_ty = self.operand_ty(&bc.func, &val);
        let src_signed = self.check.expr_types.get(&arg.id).is_some_and(|t| matches!(t, Ty::Int(i) if i.is_signed()));
        let dst_signed = dst == IntTy::I128;
        let (out_val, ok) = if src_ty == Type::Struct(sid) {
            if src_signed == dst_signed {
                (val, Operand::Const(ConstValue::Bool(true)))
            } else {
                let (_, hi) = unpack_w128(self, bc, sid, val.clone(), span);
                let fits = binary(bc, Type::Bool, BinOp::Lt, hi, u64_c(0x8000_0000_0000_0000), span);
                (val, fits)
            }
        } else {
            let neg = match src_ty {
                Type::I32 => binary(bc, Type::Bool, BinOp::Lt, val.clone(), Operand::Const(ConstValue::I32(0)), span),
                Type::I64 => binary(bc, Type::Bool, BinOp::Lt, val.clone(), Operand::Const(ConstValue::I64(0)), span),
                _ => Operand::Const(ConstValue::Bool(false)),
            };
            let ok = if !dst_signed && src_signed {
                bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: neg }, span)
            } else {
                Operand::Const(ConstValue::Bool(true))
            };
            let w = self.w128_from_scalar(bc, val, src_ty, dst_signed, slime_check::ty::IntConversion::Wrapping, span);
            (w, ok)
        };
        bc.select_operand(
            Type::Enum(eid),
            ok,
            span,
            |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![out_val.clone()] }, span),
            |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
        )
    }

    pub(crate) fn w128_from_bytes(
        &mut self,
        bc: &mut BodyCtx,
        arg: &HirExpr,
        big_endian: bool,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let arr_ty = Type::Array(Box::new(Type::U32), 16);
        let bytes_op = self.lower_expr(bc, arg);
        let arr_local = bc.value_local(bytes_op, arr_ty.clone(), span);
        let mut lo: Option<Operand> = None;
        let mut hi: Option<Operand> = None;
        for i in 0u32..16 {
            let place = vectors::lane(Place::local(arr_local), &arr_ty, i, bc, span);
            let raw = self.read_place_op(&bc.func, place);
            let masked = binary(bc, Type::U32, BinOp::BitAnd, raw, word(0xff), span);
            let b64 = emit_cast(bc, CastKind::U32ToU64, masked, Type::U64, span);
            let pos = if big_endian { 15 - i } else { i };
            let shift = (pos % 8) * 8;
            let shifted = if shift == 0 { b64 } else { binary(bc, Type::U64, BinOp::Shl, b64, word(shift), span) };
            let slot = if pos < 8 { &mut lo } else { &mut hi };
            *slot = Some(match slot.take() {
                Some(prev) => binary(bc, Type::U64, BinOp::BitOr, prev, shifted, span),
                None => shifted,
            });
        }
        pack_w128(bc, sid, lo.unwrap_or_else(|| u64_c(0)), hi.unwrap_or_else(|| u64_c(0)), span)
    }

    pub(crate) fn lower_wide128_method(
        &mut self,
        bc: &mut BodyCtx,
        signed: bool,
        method: &str,
        recv: Operand,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let sid = self.ensure_wide128_struct();
        if let Some((dst, mode)) = IntTy::conversion(method) {
            if args.is_empty() {
                return Some(self.w128_to_scalar(bc, recv, signed, dst, mode, span));
            }
        }
        match method {
            "to_string" if args.is_empty() => Some(self.w128_to_string(bc, recv, signed, span)),
            "wrapping_neg" if args.is_empty() => Some(self.w128_wneg(bc, recv, span)),
            "abs" if args.is_empty() => {
                if !signed {
                    return Some(recv);
                }
                let zero = self.w128_const(bc, 0, span);
                let neg = w128_lt(self, bc, sid, recv.clone(), zero, true, span);
                Some(bc.select_operand(
                    Type::Struct(sid),
                    neg,
                    span,
                    |bc| self.w128_neg(bc, recv.clone(), true, span),
                    |_| recv.clone(),
                ))
            }
            "checked_neg" if args.is_empty() => {
                let eid = self.ensure_option_enum(Type::Struct(sid));
                let bad = if signed {
                    let min_v = self.w128_const(bc, i128::MIN as u128, span);
                    let (lo, hi) = unpack_w128(self, bc, sid, recv.clone(), span);
                    let (mlo, mhi) = unpack_w128(self, bc, sid, min_v, span);
                    let e0 = binary(bc, Type::Bool, BinOp::Eq, lo, mlo, span);
                    let e1 = binary(bc, Type::Bool, BinOp::Eq, hi, mhi, span);
                    binary(bc, Type::Bool, BinOp::And, e0, e1, span)
                } else {
                    let (lo, hi) = unpack_w128(self, bc, sid, recv.clone(), span);
                    let o = binary(bc, Type::U64, BinOp::BitOr, lo, hi, span);
                    binary(bc, Type::Bool, BinOp::Ne, o, u64_c(0), span)
                };
                Some(bc.select_operand(
                    Type::Enum(eid),
                    bad,
                    span,
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
                    |bc| {
                        let neg = self.w128_wneg(bc, recv.clone(), span);
                        bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![neg] }, span)
                    },
                ))
            }
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                Some(match method {
                    "wrapping_add" => self.w128_wadd(bc, recv, rhs, span),
                    "wrapping_sub" => self.w128_wsub(bc, recv, rhs, span),
                    _ => self.w128_wmul(bc, recv, rhs, span),
                })
            }
            "saturating_add" | "saturating_sub" | "saturating_mul" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let op = method.strip_prefix("saturating_").expect("prefix");
                Some(self.w128_saturating(bc, op, recv, rhs, signed, span))
            }
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let op = method.strip_prefix("checked_").expect("prefix");
                let eid = self.ensure_option_enum(Type::Struct(sid));
                let (val, bad) = self.w128_checked_arith(bc, op, recv, rhs, signed, span);
                Some(bc.select_operand(
                    Type::Enum(eid),
                    bad,
                    span,
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val.clone()] }, span),
                ))
            }
            "wrapping_shl" | "wrapping_shr" if args.len() == 1 => {
                let k = self.lower_expr(bc, &args[0].value);
                Some(if method == "wrapping_shl" {
                    self.w128_shl(bc, recv, k, span)
                } else {
                    self.w128_shr(bc, recv, k, signed, span)
                })
            }
            "rotate_left" | "rotate_right" if args.len() == 1 => {
                let k_raw = self.lower_expr(bc, &args[0].value);
                let k = binary(bc, Type::U32, BinOp::BitAnd, k_raw, word(127), span);
                let is_z = binary(bc, Type::Bool, BinOp::Eq, k.clone(), word(0), span);
                Some(bc.select_operand(
                    Type::Struct(sid),
                    is_z,
                    span,
                    |_| recv.clone(),
                    |bc| {
                        let inv = binary(bc, Type::U32, BinOp::CheckedSub, word(128), k.clone(), span);
                        let (l, r) = if method == "rotate_left" {
                            (self.w128_shl(bc, recv.clone(), k.clone(), span), self.w128_shr(bc, recv.clone(), inv, false, span))
                        } else {
                            (self.w128_shl(bc, recv.clone(), inv, span), self.w128_shr(bc, recv.clone(), k.clone(), false, span))
                        };
                        let (llo, lhi) = unpack_w128(self, bc, sid, l, span);
                        let (rlo, rhi) = unpack_w128(self, bc, sid, r, span);
                        let olo = binary(bc, Type::U64, BinOp::BitOr, llo, rlo, span);
                        let ohi = binary(bc, Type::U64, BinOp::BitOr, lhi, rhi, span);
                        pack_w128(bc, sid, olo, ohi, span)
                    },
                ))
            }
            "count_ones" if args.is_empty() => {
                let (lo, hi) = unpack_w128(self, bc, sid, recv, span);
                let c0 = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::CountOnes, operand: lo }, span);
                let c1 = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::CountOnes, operand: hi }, span);
                let sum = binary(bc, Type::U64, BinOp::CheckedAdd, c0, c1, span);
                Some(emit_cast(bc, CastKind::U64ToU32Checked, sum, Type::U32, span))
            }
            "leading_zeros" if args.is_empty() => {
                let (lo, hi) = unpack_w128(self, bc, sid, recv, span);
                let hz = binary(bc, Type::Bool, BinOp::Ne, hi.clone(), u64_c(0), span);
                Some(bc.select_operand(
                    Type::U32,
                    hz,
                    span,
                    |bc| {
                        let c = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::LeadingZeros, operand: hi.clone() }, span);
                        emit_cast(bc, CastKind::U64ToU32Checked, c, Type::U32, span)
                    },
                    |bc| {
                        let c = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::LeadingZeros, operand: lo.clone() }, span);
                        let cu = emit_cast(bc, CastKind::U64ToU32Checked, c, Type::U32, span);
                        binary(bc, Type::U32, BinOp::CheckedAdd, cu, word(64), span)
                    },
                ))
            }
            "trailing_zeros" if args.is_empty() => {
                let (lo, hi) = unpack_w128(self, bc, sid, recv, span);
                let lz = binary(bc, Type::Bool, BinOp::Ne, lo.clone(), u64_c(0), span);
                Some(bc.select_operand(
                    Type::U32,
                    lz,
                    span,
                    |bc| {
                        let c = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::TrailingZeros, operand: lo.clone() }, span);
                        emit_cast(bc, CastKind::U64ToU32Checked, c, Type::U32, span)
                    },
                    |bc| {
                        let c = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::TrailingZeros, operand: hi.clone() }, span);
                        let cu = emit_cast(bc, CastKind::U64ToU32Checked, c, Type::U32, span);
                        binary(bc, Type::U32, BinOp::CheckedAdd, cu, word(64), span)
                    },
                ))
            }
            "swap_bytes" if args.is_empty() => {
                let (lo, hi) = unpack_w128(self, bc, sid, recv, span);
                let nlo = int_methods::swap_bytes(bc, None, Type::U64, hi, span);
                let nhi = int_methods::swap_bytes(bc, None, Type::U64, lo, span);
                Some(pack_w128(bc, sid, nlo, nhi, span))
            }
            "to_le_bytes" | "to_be_bytes" if args.is_empty() => {
                let be = method == "to_be_bytes";
                let (lo, hi) = unpack_w128(self, bc, sid, recv, span);
                let mut operands = Vec::with_capacity(16);
                for i in 0u32..16 {
                    let pos = if be { 15 - i } else { i };
                    let limb = if pos < 8 { lo.clone() } else { hi.clone() };
                    let shift = (pos % 8) * 8;
                    let shifted = if shift == 0 { limb } else { binary(bc, Type::U64, BinOp::Shr, limb, word(shift), span) };
                    let masked = binary(bc, Type::U64, BinOp::BitAnd, shifted, u64_c(0xff), span);
                    operands.push(emit_cast(bc, CastKind::U64ToU32Checked, masked, Type::U32, span));
                }
                Some(bc.value(
                    Type::Array(Box::new(Type::U32), 16),
                    Rvalue::Aggregate { kind: AggregateKind::Array(Type::U32), operands },
                    span,
                ))
            }
            "min" | "max" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let lt = w128_lt(self, bc, sid, recv.clone(), rhs.clone(), signed, span);
                Some(if method == "min" {
                    bc.select_operand(Type::Struct(sid), lt, span, |_| recv.clone(), |_| rhs.clone())
                } else {
                    bc.select_operand(Type::Struct(sid), lt, span, |_| rhs.clone(), |_| recv.clone())
                })
            }
            "clamp" if args.len() == 2 => {
                let lo = self.lower_expr(bc, &args[0].value);
                let hi = self.lower_expr(bc, &args[1].value);
                let too_lo = w128_lt(self, bc, sid, recv.clone(), lo.clone(), signed, span);
                Some(bc.select_operand(
                    Type::Struct(sid),
                    too_lo,
                    span,
                    |_| lo.clone(),
                    |bc| {
                        let too_hi = w128_lt(self, bc, sid, hi.clone(), recv.clone(), signed, span);
                        bc.select_operand(Type::Struct(sid), too_hi, span, |_| hi.clone(), |_| recv.clone())
                    },
                ))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_wrapper_binary(
        &mut self,
        bc: &mut BodyCtx,
        is_wrap: bool,
        inner_ty: &Ty,
        op: BinaryOp,
        (lhs, rhs): (Operand, Operand),
        span: MirSpan,
    ) -> Operand {
        if let Some(signed) = is_wide128_ty(Some(inner_ty)) {
            return match op {
                BinaryOp::Add if is_wrap => self.w128_wadd(bc, lhs, rhs, span),
                BinaryOp::Sub if is_wrap => self.w128_wsub(bc, lhs, rhs, span),
                BinaryOp::Mul if is_wrap => self.w128_wmul(bc, lhs, rhs, span),
                BinaryOp::Add => self.w128_saturating(bc, "add", lhs, rhs, signed, span),
                BinaryOp::Sub => self.w128_saturating(bc, "sub", lhs, rhs, signed, span),
                BinaryOp::Mul => self.w128_saturating(bc, "mul", lhs, rhs, signed, span),
                BinaryOp::Shl => self.w128_shl(bc, lhs, rhs, span),
                BinaryOp::Shr => self.w128_shr(bc, lhs, rhs, signed, span),
                _ => self.w128_binary(bc, op, lhs, rhs, signed, span),
            };
        }
        let rty = self.operand_ty(&bc.func, &lhs);
        match op {
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let bop = match op {
                    BinaryOp::Eq => BinOp::Eq, BinaryOp::Ne => BinOp::Ne, BinaryOp::Lt => BinOp::Lt,
                    BinaryOp::Le => BinOp::Le, BinaryOp::Gt => BinOp::Gt, _ => BinOp::Ge,
                };
                binary(bc, Type::Bool, bop, lhs, rhs, span)
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                let bits = narrow_width(Some(inner_ty)).unwrap_or_else(|| rty.int_bit_width().expect("int"));
                let masked = binary(bc, Type::U32, BinOp::BitAnd, rhs, word(bits - 1), span);
                let bop = if op == BinaryOp::Shl { BinOp::Shl } else { BinOp::Shr };
                let res = binary(bc, rty, bop, lhs, masked, span);
                wrap_to_source_width(bc, Some(inner_ty), res, span)
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let bop = match (is_wrap, op) {
                    (true, BinaryOp::Add) => BinOp::WrapAdd,
                    (true, BinaryOp::Sub) => BinOp::WrapSub,
                    (true, BinaryOp::Mul) => BinOp::WrapMul,
                    (false, BinaryOp::Add) => BinOp::SatAdd,
                    (false, BinaryOp::Sub) => BinOp::SatSub,
                    _ => BinOp::SatMul,
                };
                let res = binary(bc, rty.clone(), bop, lhs, rhs, span);
                if is_wrap {
                    return wrap_to_source_width(bc, Some(inner_ty), res, span);
                }
                let (min, max) = match inner_ty {
                    Ty::Int(IntTy::U8) => (ConstValue::U32(0), ConstValue::U32(u8::MAX.into())),
                    Ty::Int(IntTy::U16) => (ConstValue::U32(0), ConstValue::U32(u16::MAX.into())),
                    Ty::Int(IntTy::I8) => (ConstValue::I32(i8::MIN.into()), ConstValue::I32(i8::MAX.into())),
                    Ty::Int(IntTy::I16) => (ConstValue::I32(i16::MIN.into()), ConstValue::I32(i16::MAX.into())),
                    _ => return res,
                };
                emit_clamp(bc, rty, res, Operand::Const(min), Operand::Const(max), span)
            }
            _ => self.unsupported_value(span, "unsupported operator on Wrapping/Saturating"),
        }
    }

    pub(crate) fn lower_wrapper_neg(
        &mut self,
        bc: &mut BodyCtx,
        is_wrap: bool,
        inner_ty: &Ty,
        operand: Operand,
        span: MirSpan,
    ) -> Operand {
        if let Some(signed) = is_wide128_ty(Some(inner_ty)) {
            if is_wrap {
                return self.w128_wneg(bc, operand, span);
            }
            let sid = self.ensure_wide128_struct();
            if !signed {
                return self.w128_const(bc, 0, span);
            }
            let min_v = self.w128_const(bc, i128::MIN as u128, span);
            let (lo, hi) = unpack_w128(self, bc, sid, operand.clone(), span);
            let (mlo, mhi) = unpack_w128(self, bc, sid, min_v, span);
            let e0 = binary(bc, Type::Bool, BinOp::Eq, lo, mlo, span);
            let e1 = binary(bc, Type::Bool, BinOp::Eq, hi, mhi, span);
            let is_min = binary(bc, Type::Bool, BinOp::And, e0, e1, span);
            let max_c = self.w128_const(bc, i128::MAX as u128, span);
            return bc.select_operand(
                Type::Struct(sid),
                is_min,
                span,
                |_| max_c.clone(),
                |bc| self.w128_wneg(bc, operand.clone(), span),
            );
        }
        let rty = self.operand_ty(&bc.func, &operand);
        if is_wrap {
            let neg = bc.value(rty, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand }, span);
            return wrap_to_source_width(bc, Some(inner_ty), neg, span);
        }
        if rty.is_unsigned_int() {
            return default_const_for_type(&rty);
        }
        let (min, max) = match inner_ty {
            Ty::Int(IntTy::I8) => (ConstValue::I32(i8::MIN.into()), ConstValue::I32(i8::MAX.into())),
            Ty::Int(IntTy::I16) => (ConstValue::I32(i16::MIN.into()), ConstValue::I32(i16::MAX.into())),
            _ if rty == Type::I64 => (ConstValue::I64(i64::MIN), ConstValue::I64(i64::MAX)),
            _ => (ConstValue::I32(i32::MIN), ConstValue::I32(i32::MAX)),
        };
        let is_min = binary(bc, Type::Bool, BinOp::Eq, operand.clone(), Operand::Const(min), span);
        bc.select_operand(
            rty.clone(),
            is_min,
            span,
            |_| Operand::Const(max),
            |bc| {
                let neg = bc.value(rty, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: operand.clone() }, span);
                wrap_to_source_width(bc, Some(inner_ty), neg, span)
            },
        )
    }
}
