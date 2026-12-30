//! On-demand pure-MIR IEEE-754 binary16 (`f16`) and bfloat16 (`bf16`) helpers.
//!
//! Carrier: `Type::U32` holding the exact 16-bit pattern in the low 16 bits.
//! Arithmetic operates via exact `f64` MIR ops (zero double rounding, canonical
//! NaN `0x7e00` / `0x7fc0`, matching `slime_math::{f16, bf16}` bit-for-bit).
use super::*;

pub(crate) const CANON_NAN_F16_BITS: u32 = 0x7e00;
pub(crate) const CANON_NAN_BF16_BITS: u32 = 0x7fc0;

fn i32_c(n: i32) -> Operand {
    Operand::Const(ConstValue::I32(n))
}

fn u64_c(n: u64) -> Operand {
    Operand::Const(ConstValue::U64(n))
}

fn mask16(bc: &mut BodyCtx, x: Operand, span: MirSpan) -> Operand {
    binary(bc, Type::U32, BinOp::BitAnd, x, word(0xffff), span)
}

pub(super) fn lookup_helper(ctx: &MirLowerCtx<'_>, name: &str) -> Option<FuncId> {
    ctx.module.functions.iter().find(|f| f.name == name).map(|f| f.id)
}

pub(super) fn start_helper(
    ctx: &mut MirLowerCtx<'_>,
    name: &str,
    params: &[(&str, Type)],
    ret_ty: Type,
) -> (FuncId, BodyCtx, Vec<LocalId>) {
    let span = MirSpan::synthetic();
    let mut func = Function::new(name, ret_ty, span);
    let mut plocals = Vec::with_capacity(params.len());
    for (pname, pty) in params {
        plocals.push(func.add_param(*pname, pty.clone(), false, span));
    }
    let bb = func.add_block();
    func.entry_block = bb;
    let fid = ctx.module.add_function(func);
    let clone = ctx.module.functions[fid.index()].clone();
    (fid, BodyCtx::empty(clone, bb), plocals)
}

pub(super) fn finish_helper(ctx: &mut MirLowerCtx<'_>, fid: FuncId, bc: BodyCtx) {
    ctx.module.functions[fid.index()] = bc.func;
}

pub(super) fn call_helper(
    bc: &mut BodyCtx,
    fid: FuncId,
    ret_ty: Type,
    args: Vec<Operand>,
    span: MirSpan,
) -> Operand {
    let tmp = bc.new_temp(ret_ty, span);
    let next = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
        callee: Operand::FuncRef(fid),
        args,
        dst: Some(Place::local(tmp)),
        next,
        span,
    });
    bc.cur_block = next;
    Operand::Copy(Place::local(tmp))
}

pub(super) fn emit_ret(bc: &mut BodyCtx, value: Operand, span: MirSpan) {
    bc.func
        .block_mut(bc.cur_block)
        .set_term(Terminator::Return { value, span });
}

impl MirLowerCtx<'_> {
    pub(crate) fn ensure_half_to_f64(&mut self, is_bf16: bool) -> FuncId {
        let name = if is_bf16 { "__slime_bf16_to_f64" } else { "__slime_f16_to_f64" };
        if let Some(fid) = lookup_helper(self, name) {
            return fid;
        }
        let span = MirSpan::synthetic();
        let (fid, mut bc, plocals) = start_helper(self, name, &[("bits", Type::U32)], Type::F64);
        let raw = Operand::copy_local(plocals[0]);
        let bits = mask16(&mut bc, raw, span);
        let canon64 = Operand::Const(ConstValue::F64(f64::from_bits(
            slime_mir::semantics::CANON_NAN_F64_BITS,
        )));

        let out = if is_bf16 {
            let abs = binary(&mut bc, Type::U32, BinOp::BitAnd, bits.clone(), word(0x7fff), span);
            let is_nan = binary(&mut bc, Type::Bool, BinOp::Gt, abs, word(0x7f80), span);
            bc.select_operand(
                Type::F64,
                is_nan,
                span,
                |_| canon64.clone(),
                |bc| {
                    let f32_bits = binary(bc, Type::U32, BinOp::Shl, bits.clone(), word(16), span);
                    let f32_val = emit_cast(bc, CastKind::BitsToF32, f32_bits, Type::F32, span);
                    emit_cast(bc, CastKind::F32ToF64, f32_val, Type::F64, span)
                },
            )
        } else {
            let sign_m = binary(&mut bc, Type::U32, BinOp::BitAnd, bits.clone(), word(0x8000), span);
            let sign = binary(&mut bc, Type::U32, BinOp::Shl, sign_m, word(16), span);
            let exp_s = binary(&mut bc, Type::U32, BinOp::Shr, bits.clone(), word(10), span);
            let exp = binary(&mut bc, Type::U32, BinOp::BitAnd, exp_s, word(0x1f), span);
            let mant = binary(&mut bc, Type::U32, BinOp::BitAnd, bits, word(0x03ff), span);
            let exp_zero = binary(&mut bc, Type::Bool, BinOp::Eq, exp.clone(), word(0), span);
            bc.select_operand(
                Type::F64,
                exp_zero,
                span,
                |bc| {
                    let mant_zero =
                        binary(bc, Type::Bool, BinOp::Eq, mant.clone(), word(0), span);
                    bc.select_operand(
                        Type::F64,
                        mant_zero,
                        span,
                        |bc| {
                            let f32_val =
                                emit_cast(bc, CastKind::BitsToF32, sign.clone(), Type::F32, span);
                            emit_cast(bc, CastKind::F32ToF64, f32_val, Type::F64, span)
                        },
                        |bc| {
                            let lz_raw = bc.value(
                                Type::U32,
                                Rvalue::UnaryOp {
                                    op: UnOp::LeadingZeros,
                                    operand: mant.clone(),
                                },
                                span,
                            );
                            let lz = binary(bc, Type::U32, BinOp::CheckedSub, lz_raw, word(21), span);
                            let sh = binary(bc, Type::U32, BinOp::Shl, mant.clone(), lz.clone(), span);
                            let m = binary(bc, Type::U32, BinOp::BitAnd, sh, word(0x03ff), span);
                            let e_num = binary(bc, Type::U32, BinOp::CheckedSub, word(113), lz, span);
                            let e_bits = binary(bc, Type::U32, BinOp::Shl, e_num, word(23), span);
                            let m_bits = binary(bc, Type::U32, BinOp::Shl, m, word(13), span);
                            let se = binary(bc, Type::U32, BinOp::BitOr, sign.clone(), e_bits, span);
                            let f32_bits = binary(bc, Type::U32, BinOp::BitOr, se, m_bits, span);
                            let f32_val =
                                emit_cast(bc, CastKind::BitsToF32, f32_bits, Type::F32, span);
                            emit_cast(bc, CastKind::F32ToF64, f32_val, Type::F64, span)
                        },
                    )
                },
                |bc| {
                    let exp_inf = binary(bc, Type::Bool, BinOp::Eq, exp.clone(), word(0x1f), span);
                    bc.select_operand(
                        Type::F64,
                        exp_inf,
                        span,
                        |bc| {
                            let mant_zero =
                                binary(bc, Type::Bool, BinOp::Eq, mant.clone(), word(0), span);
                            bc.select_operand(
                                Type::F64,
                                mant_zero,
                                span,
                                |bc| {
                                    let f32_bits = binary(
                                        bc,
                                        Type::U32,
                                        BinOp::BitOr,
                                        sign.clone(),
                                        word(0x7f80_0000),
                                        span,
                                    );
                                    let f32_val = emit_cast(
                                        bc,
                                        CastKind::BitsToF32,
                                        f32_bits,
                                        Type::F32,
                                        span,
                                    );
                                    emit_cast(bc, CastKind::F32ToF64, f32_val, Type::F64, span)
                                },
                                |_| canon64.clone(),
                            )
                        },
                        |bc| {
                            let e_num =
                                binary(bc, Type::U32, BinOp::CheckedAdd, exp.clone(), word(112), span);
                            let e_bits = binary(bc, Type::U32, BinOp::Shl, e_num, word(23), span);
                            let m_bits = binary(bc, Type::U32, BinOp::Shl, mant.clone(), word(13), span);
                            let se = binary(bc, Type::U32, BinOp::BitOr, sign.clone(), e_bits, span);
                            let f32_bits = binary(bc, Type::U32, BinOp::BitOr, se, m_bits, span);
                            let f32_val =
                                emit_cast(bc, CastKind::BitsToF32, f32_bits, Type::F32, span);
                            emit_cast(bc, CastKind::F32ToF64, f32_val, Type::F64, span)
                        },
                    )
                },
            )
        };
        emit_ret(&mut bc, out, span);
        finish_helper(self, fid, bc);
        fid
    }

    pub(crate) fn ensure_f64_to_half(&mut self, is_bf16: bool) -> FuncId {
        let name = if is_bf16 { "__slime_f64_to_bf16" } else { "__slime_f64_to_f16" };
        if let Some(fid) = lookup_helper(self, name) {
            return fid;
        }
        let span = MirSpan::synthetic();
        let (fid, mut bc, plocals) = start_helper(self, name, &[("x", Type::F64)], Type::U32);
        let x = Operand::copy_local(plocals[0]);

        let (canon, inf_bits, max_exp, min_exp, bias, norm_shift, round_up_lim, sub_bias, frac_mask, frac_bits) =
            if is_bf16 {
                (CANON_NAN_BF16_BITS, 0x7f80u32, 127i32, -126i32, 127i32, 45u32, 0x100u64, -81i32, 0x7fu64, 7u32)
            } else {
                (CANON_NAN_F16_BITS, 0x7c00u32, 15i32, -14i32, 15i32, 42u32, 0x800u64, 28i32, 0x03ffu64, 10u32)
            };

        let bits = emit_cast(&mut bc, CastKind::F64ToBits, x, Type::U64, span);
        let sign_s = binary(&mut bc, Type::U64, BinOp::Shr, bits.clone(), word(48), span);
        let sign_m = binary(&mut bc, Type::U64, BinOp::BitAnd, sign_s, u64_c(0x8000), span);
        let sign = emit_cast(&mut bc, CastKind::U64ToU32Checked, sign_m, Type::U32, span);
        let abs = binary(
            &mut bc,
            Type::U64,
            BinOp::BitAnd,
            bits,
            u64_c(0x7fff_ffff_ffff_ffff),
            span,
        );
        let is_nan = binary(&mut bc, Type::Bool, BinOp::Gt, abs.clone(), u64_c(0x7ff0_0000_0000_0000), span);
        let out = bc.select_operand(
            Type::U32,
            is_nan,
            span,
            |_| word(canon),
            |bc| {
                let is_inf = binary(bc, Type::Bool, BinOp::Eq, abs.clone(), u64_c(0x7ff0_0000_0000_0000), span);
                bc.select_operand(
                    Type::U32,
                    is_inf,
                    span,
                    |bc| binary(bc, Type::U32, BinOp::BitOr, sign.clone(), word(inf_bits), span),
                    |bc| {
                        let is_zero = binary(bc, Type::Bool, BinOp::Eq, abs.clone(), u64_c(0), span);
                        bc.select_operand(
                            Type::U32,
                            is_zero,
                            span,
                            |_| sign.clone(),
                            |bc| {
                                let exp_s = binary(bc, Type::U64, BinOp::Shr, abs.clone(), word(52), span);
                                let exp_u = emit_cast(bc, CastKind::U64ToU32Checked, exp_s, Type::U32, span);
                                let exp_i = emit_cast(bc, CastKind::U32ToI32Wrap, exp_u, Type::I32, span);
                                let exp = binary(bc, Type::I32, BinOp::CheckedSub, exp_i, i32_c(1023), span);
                                let mant_f = binary(bc, Type::U64, BinOp::BitAnd, abs.clone(), u64_c(0x000f_ffff_ffff_ffff), span);
                                let mant = binary(bc, Type::U64, BinOp::BitOr, mant_f, u64_c(0x0010_0000_0000_0000), span);
                                let ovf = binary(bc, Type::Bool, BinOp::Gt, exp.clone(), i32_c(max_exp), span);
                                bc.select_operand(
                                    Type::U32,
                                    ovf,
                                    span,
                                    |bc| binary(bc, Type::U32, BinOp::BitOr, sign.clone(), word(inf_bits), span),
                                    |bc| {
                                        let is_norm = binary(bc, Type::Bool, BinOp::Ge, exp.clone(), i32_c(min_exp), span);
                                        bc.select_operand(
                                            Type::U32,
                                            is_norm,
                                            span,
                                            |bc| {
                                                let base = binary(bc, Type::U64, BinOp::Shr, mant.clone(), word(norm_shift), span);
                                                let rem = binary(bc, Type::U64, BinOp::BitAnd, mant.clone(), u64_c((1u64 << norm_shift) - 1), span);
                                                let half = u64_c(1u64 << (norm_shift - 1));
                                                let gt = binary(bc, Type::Bool, BinOp::Gt, rem.clone(), half.clone(), span);
                                                let eq = binary(bc, Type::Bool, BinOp::Eq, rem, half, span);
                                                let odd_b = binary(bc, Type::U64, BinOp::BitAnd, base.clone(), u64_c(1), span);
                                                let odd = binary(bc, Type::Bool, BinOp::Ne, odd_b, u64_c(0), span);
                                                let tie = binary(bc, Type::Bool, BinOp::And, eq, odd, span);
                                                let up = binary(bc, Type::Bool, BinOp::Or, gt, tie, span);
                                                let inc = bc.select_operand(Type::U64, up, span, |_| u64_c(1), |_| u64_c(0));
                                                let rounded = binary(bc, Type::U64, BinOp::WrapAdd, base, inc, span);
                                                let carry = binary(bc, Type::Bool, BinOp::Ge, rounded.clone(), u64_c(round_up_lim), span);
                                                bc.select_operand(
                                                    Type::U32,
                                                    carry,
                                                    span,
                                                    |bc| {
                                                        let e_next = binary(bc, Type::I32, BinOp::CheckedAdd, exp.clone(), i32_c(1), span);
                                                        let e_ovf = binary(bc, Type::Bool, BinOp::Gt, e_next.clone(), i32_c(max_exp), span);
                                                        bc.select_operand(
                                                            Type::U32,
                                                            e_ovf,
                                                            span,
                                                            |bc| binary(bc, Type::U32, BinOp::BitOr, sign.clone(), word(inf_bits), span),
                                                            |bc| {
                                                                let e_b = binary(bc, Type::I32, BinOp::CheckedAdd, e_next, i32_c(bias), span);
                                                                let e_u = emit_cast(bc, CastKind::I32ToU32Wrap, e_b, Type::U32, span);
                                                                let e_sh = binary(bc, Type::U32, BinOp::Shl, e_u, word(frac_bits), span);
                                                                binary(bc, Type::U32, BinOp::BitOr, sign.clone(), e_sh, span)
                                                            },
                                                        )
                                                    },
                                                    |bc| {
                                                        let e_b = binary(bc, Type::I32, BinOp::CheckedAdd, exp.clone(), i32_c(bias), span);
                                                        let e_u = emit_cast(bc, CastKind::I32ToU32Wrap, e_b, Type::U32, span);
                                                        let e_sh = binary(bc, Type::U32, BinOp::Shl, e_u, word(frac_bits), span);
                                                        let m_low = binary(bc, Type::U64, BinOp::BitAnd, rounded.clone(), u64_c(frac_mask), span);
                                                        let m_u = emit_cast(bc, CastKind::U64ToU32Checked, m_low, Type::U32, span);
                                                        let se = binary(bc, Type::U32, BinOp::BitOr, sign.clone(), e_sh, span);
                                                        binary(bc, Type::U32, BinOp::BitOr, se, m_u, span)
                                                    },
                                                )
                                            },
                                            |bc| {
                                                let shift = binary(bc, Type::I32, BinOp::CheckedSub, i32_c(sub_bias), exp.clone(), span);
                                                let unf = binary(bc, Type::Bool, BinOp::Gt, shift.clone(), i32_c(53), span);
                                                bc.select_operand(
                                                    Type::U32,
                                                    unf,
                                                    span,
                                                    |_| sign.clone(),
                                                    |bc| {
                                                        let sh_u = emit_cast(bc, CastKind::I32ToU32Wrap, shift, Type::U32, span);
                                                        let base = binary(bc, Type::U64, BinOp::Shr, mant.clone(), sh_u.clone(), span);
                                                        let p = binary(bc, Type::U64, BinOp::Shl, u64_c(1), sh_u.clone(), span);
                                                        let mask = binary(bc, Type::U64, BinOp::WrapSub, p, u64_c(1), span);
                                                        let rem = binary(bc, Type::U64, BinOp::BitAnd, mant.clone(), mask, span);
                                                        let sh_m1 = binary(bc, Type::U32, BinOp::CheckedSub, sh_u, word(1), span);
                                                        let half = binary(bc, Type::U64, BinOp::Shl, u64_c(1), sh_m1, span);
                                                        let gt = binary(bc, Type::Bool, BinOp::Gt, rem.clone(), half.clone(), span);
                                                        let eq = binary(bc, Type::Bool, BinOp::Eq, rem, half, span);
                                                        let odd_b = binary(bc, Type::U64, BinOp::BitAnd, base.clone(), u64_c(1), span);
                                                        let odd = binary(bc, Type::Bool, BinOp::Ne, odd_b, u64_c(0), span);
                                                        let tie = binary(bc, Type::Bool, BinOp::And, eq, odd, span);
                                                        let up = binary(bc, Type::Bool, BinOp::Or, gt, tie, span);
                                                        let inc = bc.select_operand(Type::U64, up, span, |_| u64_c(1), |_| u64_c(0));
                                                        let rounded = binary(bc, Type::U64, BinOp::WrapAdd, base, inc, span);
                                                        let r_u = emit_cast(bc, CastKind::U64ToU32Checked, rounded, Type::U32, span);
                                                        binary(bc, Type::U32, BinOp::BitOr, sign.clone(), r_u, span)
                                                    },
                                                )
                                            },
                                        )
                                    },
                                )
                            },
                        )
                    },
                )
            },
        );
        emit_ret(&mut bc, out, span);
        finish_helper(self, fid, bc);
        fid
    }

    pub(crate) fn half_to_f64(&mut self, bc: &mut BodyCtx, is_bf16: bool, x: Operand, span: MirSpan) -> Operand {
        let fid = self.ensure_half_to_f64(is_bf16);
        call_helper(bc, fid, Type::F64, vec![x], span)
    }

    pub(crate) fn f64_to_half(&mut self, bc: &mut BodyCtx, is_bf16: bool, x: Operand, span: MirSpan) -> Operand {
        let fid = self.ensure_f64_to_half(is_bf16);
        call_helper(bc, fid, Type::U32, vec![x], span)
    }

    pub(crate) fn half_neg(&mut self, bc: &mut BodyCtx, is_bf16: bool, x: Operand, span: MirSpan) -> Operand {
        let (exp_mask, canon) = if is_bf16 { (0x7f80u32, CANON_NAN_BF16_BITS) } else { (0x7c00u32, CANON_NAN_F16_BITS) };
        let bits = mask16(bc, x, span);
        let abs = binary(bc, Type::U32, BinOp::BitAnd, bits.clone(), word(0x7fff), span);
        let is_nan = binary(bc, Type::Bool, BinOp::Gt, abs, word(exp_mask), span);
        bc.select_operand(
            Type::U32,
            is_nan,
            span,
            |_| word(canon),
            |bc| binary(bc, Type::U32, BinOp::BitXor, bits, word(0x8000), span),
        )
    }

    pub(crate) fn half_abs(&mut self, bc: &mut BodyCtx, x: Operand, span: MirSpan) -> Operand {
        binary(bc, Type::U32, BinOp::BitAnd, x, word(0x7fff), span)
    }

    pub(crate) fn half_binary(
        &mut self,
        bc: &mut BodyCtx,
        is_bf16: bool,
        op: BinOp,
        lhs: Operand,
        rhs: Operand,
        span: MirSpan,
    ) -> Operand {
        let lf = self.half_to_f64(bc, is_bf16, lhs, span);
        let rf = self.half_to_f64(bc, is_bf16, rhs, span);
        if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
            return binary(bc, Type::Bool, op, lf, rf, span);
        }
        let res = binary(bc, Type::F64, op, lf, rf, span);
        self.f64_to_half(bc, is_bf16, res, span)
    }

    pub(crate) fn half_unary(
        &mut self,
        bc: &mut BodyCtx,
        is_bf16: bool,
        op: UnOp,
        x: Operand,
        span: MirSpan,
    ) -> Operand {
        if op == UnOp::FAbs {
            return self.half_abs(bc, x, span);
        }
        let xf = self.half_to_f64(bc, is_bf16, x, span);
        let res = bc.value(Type::F64, Rvalue::UnaryOp { op, operand: xf }, span);
        self.f64_to_half(bc, is_bf16, res, span)
    }
}

pub(crate) fn is_half_ty(ty: Option<&Ty>) -> Option<bool> {
    match ty {
        Some(Ty::Float(FloatTy::F16)) => Some(false),
        Some(Ty::Float(FloatTy::Bf16)) => Some(true),
        _ => None,
    }
}

/// Pure IEEE-754 round-to-nearest-even conversion for compile-time `f16`/`bf16` literals.
pub(crate) fn f64_to_half_bits(x: f64, is_bf16: bool) -> u32 {
    let (canon, inf_bits, max_exp, min_exp, bias, norm_shift, round_lim, sub_bias, frac_mask, frac_bits) =
        if is_bf16 {
            (CANON_NAN_BF16_BITS, 0x7f80u32, 127i32, -126i32, 127i32, 45u32, 0x100u64, -81i32, 0x7fu64, 7u32)
        } else {
            (CANON_NAN_F16_BITS, 0x7c00u32, 15i32, -14i32, 15i32, 42u32, 0x800u64, 28i32, 0x03ffu64, 10u32)
        };
    let bits = x.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u32;
    let abs = bits & 0x7fff_ffff_ffff_ffff;
    if abs > 0x7ff0_0000_0000_0000 {
        return canon;
    }
    if abs == 0x7ff0_0000_0000_0000 {
        return sign | inf_bits;
    }
    if abs == 0 {
        return sign;
    }
    let exp = ((abs >> 52) as i32) - 1023;
    let mant = (abs & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    if exp > max_exp {
        return sign | inf_bits;
    }
    if exp >= min_exp {
        let base = mant >> norm_shift;
        let rem = mant & ((1u64 << norm_shift) - 1);
        let half = 1u64 << (norm_shift - 1);
        let rounded = base + u64::from(rem > half || (rem == half && (base & 1) != 0));
        let (e_out, m_out) = if rounded >= round_lim {
            (exp + 1, 0u64)
        } else {
            (exp, rounded & frac_mask)
        };
        if e_out > max_exp {
            return sign | inf_bits;
        }
        return sign | (((e_out + bias) as u32) << frac_bits) | (m_out as u32);
    }
    let shift = sub_bias - exp;
    if shift > 53 {
        return sign;
    }
    let shift_u = shift as u32;
    let base = mant >> shift_u;
    let rem = mant & ((1u64 << shift_u) - 1);
    let half = 1u64 << (shift_u - 1);
    sign | ((base + u64::from(rem > half || (rem == half && (base & 1) != 0))) as u32)
}

impl MirLowerCtx<'_> {
    pub(crate) fn lower_half_method(
        &mut self,
        bc: &mut BodyCtx,
        is_bf16: bool,
        method: &str,
        recv: Operand,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        match method {
            "to_bits" if args.is_empty() => return Some(mask16(bc, recv, span)),
            "abs" if args.is_empty() => return Some(self.half_abs(bc, recv, span)),
            "to_f16" if args.is_empty() && !is_bf16 => return Some(mask16(bc, recv, span)),
            "to_bf16" if args.is_empty() && is_bf16 => return Some(mask16(bc, recv, span)),
            _ => {}
        }
        if let Some(op) = BuiltinSym::from_name(method).and_then(unary_float_op) {
            if args.is_empty() {
                return Some(self.half_unary(bc, is_bf16, op, recv, span));
            }
        }
        let xf = self.half_to_f64(bc, is_bf16, recv, span);
        match method {
            "to_f64" if args.is_empty() => Some(xf),
            "to_string" if args.is_empty() => {
                Some(self.lower_display_value(bc, xf, Type::F64, &Ty::Float(FloatTy::F64), span))
            }
            "to_f32" if args.is_empty() => {
                Some(emit_cast(bc, CastKind::F64ToF32, xf, Type::F32, span))
            }
            "to_f16" if args.is_empty() => Some(self.f64_to_half(bc, false, xf, span)),
            "to_bf16" if args.is_empty() => Some(self.f64_to_half(bc, true, xf, span)),
            "to_i64" | "trunc_i64" if args.is_empty() => {
                Some(emit_cast(bc, CastKind::F64ToI64Checked, xf, Type::I64, span))
            }
            "to_u32" if args.is_empty() => {
                Some(emit_cast(bc, CastKind::F64ToU32Checked, xf, Type::U32, span))
            }
            "trunc_i32" | "round_i32" | "ceil_i32" | "floor_i32" if args.is_empty() => {
                let rounded = match method {
                    "round_i32" => bc.value(Type::F64, Rvalue::UnaryOp { op: UnOp::FRound, operand: xf }, span),
                    "ceil_i32" => bc.value(Type::F64, Rvalue::UnaryOp { op: UnOp::FCeil, operand: xf }, span),
                    "floor_i32" => bc.value(Type::F64, Rvalue::UnaryOp { op: UnOp::FFloor, operand: xf }, span),
                    _ => xf,
                };
                let wide = emit_cast(bc, CastKind::F64ToI64Checked, rounded, Type::I64, span);
                Some(emit_cast(bc, CastKind::I64ToI32Checked, wide, Type::I32, span))
            }
            "wrap_u8" | "clamp_u8" if args.is_empty() => {
                Some(numeric::byte(bc, Type::F64, xf, method == "clamp_u8", span))
            }
            "asin" | "acos" if args.is_empty() => {
                let sym = if method == "asin" { BuiltinSym::FnAsin } else { BuiltinSym::FnAcos };
                let out = self.emit_asin_acos(bc, sym, &Type::F64, xf, span);
                Some(self.f64_to_half(bc, is_bf16, out, span))
            }
            "atan" | "fract" if args.is_empty() => {
                let sym = if method == "atan" { BuiltinSym::FnAtan } else { BuiltinSym::FnFract };
                let out = vectors::scalar_math_pub(bc, sym, Type::F64, &[xf], span);
                Some(self.f64_to_half(bc, is_bf16, out, span))
            }
            "pow" | "min" | "max" | "atan2" | "hypot" if args.len() == 1 => {
                let raw = self.lower_expr(bc, &args[0].value);
                let yf = self.half_to_f64(bc, is_bf16, raw, span);
                let out = match method {
                    "pow" => binary(bc, Type::F64, BinOp::FPow, xf, yf, span),
                    "min" => binary(bc, Type::F64, BinOp::FMin, xf, yf, span),
                    "max" => binary(bc, Type::F64, BinOp::FMax, xf, yf, span),
                    "atan2" => binary(bc, Type::F64, BinOp::FAtan2, xf, yf, span),
                    _ => vectors::scalar_math_pub(bc, BuiltinSym::FnHypot, Type::F64, &[xf, yf], span),
                };
                Some(self.f64_to_half(bc, is_bf16, out, span))
            }
            "clamp" if args.len() == 2 => {
                let lo_r = self.lower_expr(bc, &args[0].value);
                let lo = self.half_to_f64(bc, is_bf16, lo_r, span);
                let hi_r = self.lower_expr(bc, &args[1].value);
                let hi = self.half_to_f64(bc, is_bf16, hi_r, span);
                let out = emit_clamp(bc, Type::F64, xf, lo, hi, span);
                Some(self.f64_to_half(bc, is_bf16, out, span))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_to_half(
        &mut self,
        bc: &mut BodyCtx,
        is_bf16: bool,
        recv: Operand,
        rty: Type,
        span: MirSpan,
    ) -> Operand {
        let xf = match rty {
            Type::F64 => recv,
            Type::F32 => emit_cast(bc, CastKind::F32ToF64, recv, Type::F64, span),
            Type::I32 => emit_cast(bc, CastKind::I32ToF64, recv, Type::F64, span),
            Type::U32 => emit_cast(bc, CastKind::U32ToF64, recv, Type::F64, span),
            Type::I64 => emit_cast(bc, CastKind::I64ToF64, recv, Type::F64, span),
            Type::U64 => emit_cast(bc, CastKind::U64ToF64, recv, Type::F64, span),
            _ => return self.unsupported_value(span, "unsupported float conversion"),
        };
        self.f64_to_half(bc, is_bf16, xf, span)
    }
}
