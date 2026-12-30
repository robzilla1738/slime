//! On-demand pure-MIR 128-bit integer (`i128`/`u128`), `Wrapping<T>`, and `Saturating<T>`.
//!
//! `i128`/`u128` share a single `@copy` struct `__SlimeWide128 { lo: u64, hi: u64 }`
//! in two's complement little-endian limb order (zero `slime-mir` ABI churn,
//! 0 B overhead when unused, bit-exact parity across VM, Cranelift, LLVM, and Wasm32).
use super::half_float::{call_helper, emit_ret, finish_helper, lookup_helper, start_helper};
use super::*;

pub(crate) fn u64_c(n: u64) -> Operand {
    Operand::Const(ConstValue::U64(n))
}

fn bool_c(b: bool) -> Operand {
    Operand::Const(ConstValue::Bool(b))
}

pub(crate) fn is_wide128_ty(ty: Option<&Ty>) -> Option<bool> {
    match ty {
        Some(Ty::Int(IntTy::I128)) => Some(true),
        Some(Ty::Int(IntTy::U128)) => Some(false),
        _ => None,
    }
}

pub(crate) fn unwrap_wrapper_ty(ty: Option<&Ty>) -> Option<(bool, &Ty)> {
    match ty {
        Some(Ty::Wrapping(inner)) => Some((true, inner.as_ref())),
        Some(Ty::Saturating(inner)) => Some((false, inner.as_ref())),
        _ => None,
    }
}

pub(crate) fn pack_w128(
    bc: &mut BodyCtx,
    sid: StructId,
    lo: Operand,
    hi: Operand,
    span: MirSpan,
) -> Operand {
    bc.value(
        Type::Struct(sid),
        Rvalue::Aggregate {
            kind: AggregateKind::Struct(sid),
            operands: vec![lo, hi],
        },
        span,
    )
}

pub(crate) fn unpack_w128(
    ctx: &MirLowerCtx<'_>,
    bc: &mut BodyCtx,
    sid: StructId,
    val: Operand,
    span: MirSpan,
) -> (Operand, Operand) {
    let tmp = bc.value_local(val, Type::Struct(sid), span);
    let lo = ctx.read_place_op(&bc.func, Place::local(tmp).field(0));
    let hi = ctx.read_place_op(&bc.func, Place::local(tmp).field(1));
    (lo, hi)
}

fn w128_eq(
    ctx: &MirLowerCtx<'_>,
    bc: &mut BodyCtx,
    sid: StructId,
    a: Operand,
    b: Operand,
    span: MirSpan,
) -> Operand {
    let (alo, ahi) = unpack_w128(ctx, bc, sid, a, span);
    let (blo, bhi) = unpack_w128(ctx, bc, sid, b, span);
    let eq_lo = binary(bc, Type::Bool, BinOp::Eq, alo, blo, span);
    let eq_hi = binary(bc, Type::Bool, BinOp::Eq, ahi, bhi, span);
    binary(bc, Type::Bool, BinOp::And, eq_lo, eq_hi, span)
}

pub(crate) fn w128_lt(
    ctx: &MirLowerCtx<'_>,
    bc: &mut BodyCtx,
    sid: StructId,
    a: Operand,
    b: Operand,
    signed: bool,
    span: MirSpan,
) -> Operand {
    let (alo, ahi) = unpack_w128(ctx, bc, sid, a, span);
    let (blo, bhi) = unpack_w128(ctx, bc, sid, b, span);
    let hi_lt = if signed {
        let sa = emit_cast(bc, CastKind::U64ToI64Wrap, ahi.clone(), Type::I64, span);
        let sb = emit_cast(bc, CastKind::U64ToI64Wrap, bhi.clone(), Type::I64, span);
        binary(bc, Type::Bool, BinOp::Lt, sa, sb, span)
    } else {
        binary(bc, Type::Bool, BinOp::Lt, ahi.clone(), bhi.clone(), span)
    };
    let hi_eq = binary(bc, Type::Bool, BinOp::Eq, ahi, bhi, span);
    let lo_lt = binary(bc, Type::Bool, BinOp::Lt, alo, blo, span);
    let lo_part = binary(bc, Type::Bool, BinOp::And, hi_eq, lo_lt, span);
    binary(bc, Type::Bool, BinOp::Or, hi_lt, lo_part, span)
}

fn w128_is_zero(
    ctx: &MirLowerCtx<'_>,
    bc: &mut BodyCtx,
    sid: StructId,
    a: Operand,
    span: MirSpan,
) -> Operand {
    let (lo, hi) = unpack_w128(ctx, bc, sid, a, span);
    let or_bits = binary(bc, Type::U64, BinOp::BitOr, lo, hi, span);
    binary(bc, Type::Bool, BinOp::Eq, or_bits, u64_c(0), span)
}

fn trap_div_zero(bc: &mut BodyCtx, cond: Operand, span: MirSpan) {
    let fail = bc.func.add_block();
    let ok = bc.func.add_block();
    bc.func.block_mut(bc.cur_block).set_term(Terminator::Branch {
        cond,
        then_block: fail,
        else_block: ok,
        span,
    });
    bc.func.trap_cleanup.insert(fail, fail);
    bc.func
        .block_mut(fail)
        .set_term(Terminator::Trap { code: TrapCode::DivideByZero, span });
    bc.cur_block = ok;
}

impl MirLowerCtx<'_> {
    pub(crate) fn ensure_wide128_struct(&mut self) -> StructId {
        if let Some(s) = self.module.structs.iter().find(|s| s.name == "__SlimeWide128") {
            return s.id;
        }
        let sp = MirSpan::synthetic();
        self.module.add_struct(StructDef {
            id: StructId(0),
            name: "__SlimeWide128".to_owned(),
            fields: vec![
                FieldDef { name: "lo".to_owned(), ty: Type::U64, span: sp, default_value: None },
                FieldDef { name: "hi".to_owned(), ty: Type::U64, span: sp, default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp,
        })
    }

    pub(crate) fn w128_const(&mut self, bc: &mut BodyCtx, bits: u128, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        pack_w128(bc, sid, u64_c(bits as u64), u64_c((bits >> 64) as u64), span)
    }

    pub(crate) fn w128_wadd(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let (alo, ahi) = unpack_w128(self, bc, sid, a, span);
        let (blo, bhi) = unpack_w128(self, bc, sid, b, span);
        let lo = binary(bc, Type::U64, BinOp::WrapAdd, alo.clone(), blo, span);
        let carry_b = binary(bc, Type::Bool, BinOp::Lt, lo.clone(), alo, span);
        let carry = bc.select_operand(Type::U64, carry_b, span, |_| u64_c(1), |_| u64_c(0));
        let hi0 = binary(bc, Type::U64, BinOp::WrapAdd, ahi, bhi, span);
        let hi = binary(bc, Type::U64, BinOp::WrapAdd, hi0, carry, span);
        pack_w128(bc, sid, lo, hi, span)
    }

    pub(crate) fn w128_wsub(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let (alo, ahi) = unpack_w128(self, bc, sid, a, span);
        let (blo, bhi) = unpack_w128(self, bc, sid, b, span);
        let lo = binary(bc, Type::U64, BinOp::WrapSub, alo.clone(), blo.clone(), span);
        let borrow_b = binary(bc, Type::Bool, BinOp::Lt, alo, blo, span);
        let borrow = bc.select_operand(Type::U64, borrow_b, span, |_| u64_c(1), |_| u64_c(0));
        let hi0 = binary(bc, Type::U64, BinOp::WrapSub, ahi, bhi, span);
        let hi = binary(bc, Type::U64, BinOp::WrapSub, hi0, borrow, span);
        pack_w128(bc, sid, lo, hi, span)
    }

    pub(crate) fn w128_wneg(&mut self, bc: &mut BodyCtx, a: Operand, span: MirSpan) -> Operand {
        let zero = self.w128_const(bc, 0, span);
        self.w128_wsub(bc, zero, a, span)
    }

    /// Exact unsigned 64x64 -> 128-bit product using 32-bit partial products.
    pub(crate) fn ensure_u64_mul_wide(&mut self) -> FuncId {
        let name = "__slime_u64_mul_wide";
        if let Some(fid) = lookup_helper(self, name) {
            return fid;
        }
        let sid = self.ensure_wide128_struct();
        let sp = MirSpan::synthetic();
        let (fid, mut bc, pl) = start_helper(self, name, &[("a", Type::U64), ("b", Type::U64)], Type::Struct(sid));
        let a = Operand::copy_local(pl[0]);
        let b = Operand::copy_local(pl[1]);
        let mask = u64_c(0xffff_ffff);
        let a0 = binary(&mut bc, Type::U64, BinOp::BitAnd, a.clone(), mask.clone(), sp);
        let a1 = binary(&mut bc, Type::U64, BinOp::Shr, a, word(32), sp);
        let b0 = binary(&mut bc, Type::U64, BinOp::BitAnd, b.clone(), mask.clone(), sp);
        let b1 = binary(&mut bc, Type::U64, BinOp::Shr, b, word(32), sp);
        let p00 = binary(&mut bc, Type::U64, BinOp::WrapMul, a0.clone(), b0.clone(), sp);
        let p01 = binary(&mut bc, Type::U64, BinOp::WrapMul, a0, b1.clone(), sp);
        let p10 = binary(&mut bc, Type::U64, BinOp::WrapMul, a1.clone(), b0, sp);
        let p11 = binary(&mut bc, Type::U64, BinOp::WrapMul, a1, b1, sp);
        let p00_hi = binary(&mut bc, Type::U64, BinOp::Shr, p00.clone(), word(32), sp);
        let p01_lo = binary(&mut bc, Type::U64, BinOp::BitAnd, p01.clone(), mask.clone(), sp);
        let p10_lo = binary(&mut bc, Type::U64, BinOp::BitAnd, p10.clone(), mask, sp);
        let m0 = binary(&mut bc, Type::U64, BinOp::WrapAdd, p00_hi, p01_lo, sp);
        let mid = binary(&mut bc, Type::U64, BinOp::WrapAdd, m0, p10_lo, sp);
        let lo_low = binary(&mut bc, Type::U64, BinOp::BitAnd, p00, u64_c(0xffff_ffff), sp);
        let mid_sh = binary(&mut bc, Type::U64, BinOp::Shl, mid.clone(), word(32), sp);
        let lo = binary(&mut bc, Type::U64, BinOp::BitOr, lo_low, mid_sh, sp);
        let p01_hi = binary(&mut bc, Type::U64, BinOp::Shr, p01, word(32), sp);
        let p10_hi = binary(&mut bc, Type::U64, BinOp::Shr, p10, word(32), sp);
        let mid_hi = binary(&mut bc, Type::U64, BinOp::Shr, mid, word(32), sp);
        let h0 = binary(&mut bc, Type::U64, BinOp::WrapAdd, p11, p01_hi, sp);
        let h1 = binary(&mut bc, Type::U64, BinOp::WrapAdd, h0, p10_hi, sp);
        let hi = binary(&mut bc, Type::U64, BinOp::WrapAdd, h1, mid_hi, sp);
        let res = pack_w128(&mut bc, sid, lo, hi, sp);
        emit_ret(&mut bc, res, sp);
        finish_helper(self, fid, bc);
        fid
    }

    pub(crate) fn w128_wmul(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let mul_fid = self.ensure_u64_mul_wide();
        let (alo, ahi) = unpack_w128(self, bc, sid, a, span);
        let (blo, bhi) = unpack_w128(self, bc, sid, b, span);
        let p = call_helper(bc, mul_fid, Type::Struct(sid), vec![alo.clone(), blo.clone()], span);
        let (plo, phi) = unpack_w128(self, bc, sid, p, span);
        let c1 = binary(bc, Type::U64, BinOp::WrapMul, alo, bhi, span);
        let c2 = binary(bc, Type::U64, BinOp::WrapMul, ahi, blo, span);
        let h0 = binary(bc, Type::U64, BinOp::WrapAdd, phi, c1, span);
        let hi = binary(bc, Type::U64, BinOp::WrapAdd, h0, c2, span);
        pack_w128(bc, sid, plo, hi, span)
    }

    pub(crate) fn w128_shl(&mut self, bc: &mut BodyCtx, a: Operand, k: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let k = binary(bc, Type::U32, BinOp::BitAnd, k, word(127), span);
        let (lo, hi) = unpack_w128(self, bc, sid, a, span);
        let is_zero = binary(bc, Type::Bool, BinOp::Eq, k.clone(), word(0), span);
        bc.select_operand(
            Type::Struct(sid),
            is_zero,
            span,
            |bc| pack_w128(bc, sid, lo.clone(), hi.clone(), span),
            |bc| {
                let lt64 = binary(bc, Type::Bool, BinOp::Lt, k.clone(), word(64), span);
                bc.select_operand(
                    Type::Struct(sid),
                    lt64,
                    span,
                    |bc| {
                        let inv = binary(bc, Type::U32, BinOp::CheckedSub, word(64), k.clone(), span);
                        let nlo = binary(bc, Type::U64, BinOp::Shl, lo.clone(), k.clone(), span);
                        let h1 = binary(bc, Type::U64, BinOp::Shl, hi.clone(), k.clone(), span);
                        let h2 = binary(bc, Type::U64, BinOp::Shr, lo.clone(), inv, span);
                        let nhi = binary(bc, Type::U64, BinOp::BitOr, h1, h2, span);
                        pack_w128(bc, sid, nlo, nhi, span)
                    },
                    |bc| {
                        let km = binary(bc, Type::U32, BinOp::CheckedSub, k.clone(), word(64), span);
                        let nhi = binary(bc, Type::U64, BinOp::Shl, lo.clone(), km, span);
                        pack_w128(bc, sid, u64_c(0), nhi, span)
                    },
                )
            },
        )
    }

    pub(crate) fn w128_shr(&mut self, bc: &mut BodyCtx, a: Operand, k: Operand, signed: bool, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let k = binary(bc, Type::U32, BinOp::BitAnd, k, word(127), span);
        let (lo, hi) = unpack_w128(self, bc, sid, a, span);
        let is_zero = binary(bc, Type::Bool, BinOp::Eq, k.clone(), word(0), span);
        bc.select_operand(
            Type::Struct(sid),
            is_zero,
            span,
            |bc| pack_w128(bc, sid, lo.clone(), hi.clone(), span),
            |bc| {
                let lt64 = binary(bc, Type::Bool, BinOp::Lt, k.clone(), word(64), span);
                bc.select_operand(
                    Type::Struct(sid),
                    lt64,
                    span,
                    |bc| {
                        let inv = binary(bc, Type::U32, BinOp::CheckedSub, word(64), k.clone(), span);
                        let l1 = binary(bc, Type::U64, BinOp::Shr, lo.clone(), k.clone(), span);
                        let l2 = binary(bc, Type::U64, BinOp::Shl, hi.clone(), inv, span);
                        let nlo = binary(bc, Type::U64, BinOp::BitOr, l1, l2, span);
                        let nhi = if signed {
                            let sh = emit_cast(bc, CastKind::U64ToI64Wrap, hi.clone(), Type::I64, span);
                            let sr = binary(bc, Type::I64, BinOp::Shr, sh, k.clone(), span);
                            emit_cast(bc, CastKind::I64ToU64Wrap, sr, Type::U64, span)
                        } else {
                            binary(bc, Type::U64, BinOp::Shr, hi.clone(), k.clone(), span)
                        };
                        pack_w128(bc, sid, nlo, nhi, span)
                    },
                    |bc| {
                        let km = binary(bc, Type::U32, BinOp::CheckedSub, k.clone(), word(64), span);
                        if signed {
                            let sh = emit_cast(bc, CastKind::U64ToI64Wrap, hi.clone(), Type::I64, span);
                            let nlo_i = binary(bc, Type::I64, BinOp::Shr, sh.clone(), km, span);
                            let nlo = emit_cast(bc, CastKind::I64ToU64Wrap, nlo_i, Type::U64, span);
                            let fill_i = binary(bc, Type::I64, BinOp::Shr, sh, word(63), span);
                            let fill = emit_cast(bc, CastKind::I64ToU64Wrap, fill_i, Type::U64, span);
                            pack_w128(bc, sid, nlo, fill, span)
                        } else {
                            let nlo = binary(bc, Type::U64, BinOp::Shr, hi.clone(), km, span);
                            pack_w128(bc, sid, nlo, u64_c(0), span)
                        }
                    },
                )
            },
        )
    }

    pub(crate) fn ensure_u128_div_rem(&mut self, want_rem: bool) -> FuncId {
        let name = if want_rem { "__slime_u128_rem" } else { "__slime_u128_div" };
        if let Some(fid) = lookup_helper(self, name) {
            return fid;
        }
        let sid = self.ensure_wide128_struct();
        let sp = MirSpan::synthetic();
        let (fid, mut bc, pl) = start_helper(
            self,
            name,
            &[("a", Type::Struct(sid)), ("b", Type::Struct(sid))],
            Type::Struct(sid),
        );
        let a = Operand::copy_local(pl[0]);
        let b = Operand::copy_local(pl[1]);
        let bz = w128_is_zero(self, &mut bc, sid, b.clone(), sp);
        trap_div_zero(&mut bc, bz, sp);

        let (alo, ahi) = unpack_w128(self, &mut bc, sid, a, sp);
        let q_lo = bc.value_local(u64_c(0), Type::U64, sp);
        let q_hi = bc.value_local(u64_c(0), Type::U64, sp);
        let r_lo = bc.value_local(u64_c(0), Type::U64, sp);
        let r_hi = bc.value_local(u64_c(0), Type::U64, sp);
        let idx = bc.value_local(word(128), Type::U32, sp);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let sub_bb = bc.func.add_block();
        let cont_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);

        bc.cur_block = head;
        let more = binary(&mut bc, Type::Bool, BinOp::Gt, Operand::copy_local(idx), word(0), sp);
        bc.fork(more, body, done, sp);

        bc.cur_block = body;
        let i_val = binary(&mut bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(idx), word(1), sp);
        bc.emit(Statement::Assign { place: Place::local(idx), rvalue: Rvalue::Use(i_val.clone()), span: sp });
        let rhi_sh = binary(&mut bc, Type::U64, BinOp::Shl, Operand::copy_local(r_hi), word(1), sp);
        let rlo_top = binary(&mut bc, Type::U64, BinOp::Shr, Operand::copy_local(r_lo), word(63), sp);
        let next_rhi = binary(&mut bc, Type::U64, BinOp::BitOr, rhi_sh, rlo_top, sp);
        let in_hi = binary(&mut bc, Type::Bool, BinOp::Ge, i_val.clone(), word(64), sp);
        let bit = bc.select_operand(
            Type::U64,
            in_hi.clone(),
            sp,
            |bc| {
                let km = binary(bc, Type::U32, BinOp::CheckedSub, i_val.clone(), word(64), sp);
                let s = binary(bc, Type::U64, BinOp::Shr, ahi.clone(), km, sp);
                binary(bc, Type::U64, BinOp::BitAnd, s, u64_c(1), sp)
            },
            |bc| {
                let s = binary(bc, Type::U64, BinOp::Shr, alo.clone(), i_val.clone(), sp);
                binary(bc, Type::U64, BinOp::BitAnd, s, u64_c(1), sp)
            },
        );
        let rlo_sh = binary(&mut bc, Type::U64, BinOp::Shl, Operand::copy_local(r_lo), word(1), sp);
        let next_rlo = binary(&mut bc, Type::U64, BinOp::BitOr, rlo_sh, bit, sp);
        bc.emit(Statement::Assign { place: Place::local(r_lo), rvalue: Rvalue::Use(next_rlo.clone()), span: sp });
        bc.emit(Statement::Assign { place: Place::local(r_hi), rvalue: Rvalue::Use(next_rhi.clone()), span: sp });

        let r_val = pack_w128(&mut bc, sid, next_rlo, next_rhi, sp);
        let r_lt_b = w128_lt(self, &mut bc, sid, r_val.clone(), b.clone(), false, sp);
        bc.fork(r_lt_b, cont_bb, sub_bb, sp);

        bc.cur_block = sub_bb;
        let diff = self.w128_wsub(&mut bc, r_val, b, sp);
        let (dlo, dhi) = unpack_w128(self, &mut bc, sid, diff, sp);
        bc.emit(Statement::Assign { place: Place::local(r_lo), rvalue: Rvalue::Use(dlo), span: sp });
        bc.emit(Statement::Assign { place: Place::local(r_hi), rvalue: Rvalue::Use(dhi), span: sp });
        let q_hi_bb = bc.func.add_block();
        let q_lo_bb = bc.func.add_block();
        bc.fork(in_hi, q_hi_bb, q_lo_bb, sp);
        bc.cur_block = q_hi_bb;
        let km = binary(&mut bc, Type::U32, BinOp::CheckedSub, i_val.clone(), word(64), sp);
        let qm = binary(&mut bc, Type::U64, BinOp::Shl, u64_c(1), km, sp);
        let nqh = binary(&mut bc, Type::U64, BinOp::BitOr, Operand::copy_local(q_hi), qm, sp);
        bc.emit(Statement::Assign { place: Place::local(q_hi), rvalue: Rvalue::Use(nqh), span: sp });
        bc.jumps(cont_bb);
        bc.cur_block = q_lo_bb;
        let qlm = binary(&mut bc, Type::U64, BinOp::Shl, u64_c(1), i_val, sp);
        let nql = binary(&mut bc, Type::U64, BinOp::BitOr, Operand::copy_local(q_lo), qlm, sp);
        bc.emit(Statement::Assign { place: Place::local(q_lo), rvalue: Rvalue::Use(nql), span: sp });
        bc.jumps(cont_bb);

        bc.cur_block = cont_bb;
        bc.jumps(head);

        bc.cur_block = done;
        let out = if want_rem {
            pack_w128(&mut bc, sid, Operand::copy_local(r_lo), Operand::copy_local(r_hi), sp)
        } else {
            pack_w128(&mut bc, sid, Operand::copy_local(q_lo), Operand::copy_local(q_hi), sp)
        };
        emit_ret(&mut bc, out, sp);
        finish_helper(self, fid, bc);
        fid
    }

    pub(crate) fn w128_div_rem(
        &mut self,
        bc: &mut BodyCtx,
        a: Operand,
        b: Operand,
        signed: bool,
        want_rem: bool,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let udiv = self.ensure_u128_div_rem(want_rem);
        if !signed {
            return call_helper(bc, udiv, Type::Struct(sid), vec![a, b], span);
        }
        let bz = w128_is_zero(self, bc, sid, b.clone(), span);
        trap_div_zero(bc, bz, span);
        let min_v = self.w128_const(bc, i128::MIN as u128, span);
        let neg1 = self.w128_const(bc, (-1i128) as u128, span);
        let is_min = w128_eq(self, bc, sid, a.clone(), min_v, span);
        let is_n1 = w128_eq(self, bc, sid, b.clone(), neg1, span);
        let ovf = binary(bc, Type::Bool, BinOp::And, is_min, is_n1, span);
        trap_on_overflow(bc, ovf, span);
        let zero = self.w128_const(bc, 0, span);
        let aneg = w128_lt(self, bc, sid, a.clone(), zero.clone(), true, span);
        let bneg = w128_lt(self, bc, sid, b.clone(), zero, true, span);
        let ua = bc.select_operand(Type::Struct(sid), aneg.clone(), span, |bc| self.w128_wneg(bc, a.clone(), span), |_| a.clone());
        let ub = bc.select_operand(Type::Struct(sid), bneg.clone(), span, |bc| self.w128_wneg(bc, b.clone(), span), |_| b.clone());
        let mag = call_helper(bc, udiv, Type::Struct(sid), vec![ua, ub], span);
        let flip = if want_rem { aneg } else { binary(bc, Type::Bool, BinOp::Ne, aneg, bneg, span) };
        bc.select_operand(Type::Struct(sid), flip, span, |bc| self.w128_wneg(bc, mag.clone(), span), |_| mag.clone())
    }

    pub(crate) fn w128_checked_arith(
        &mut self,
        bc: &mut BodyCtx,
        op: &str,
        a: Operand,
        b: Operand,
        signed: bool,
        span: MirSpan,
    ) -> (Operand, Operand) {
        let sid = self.ensure_wide128_struct();
        match op {
            "add" => {
                let res = self.w128_wadd(bc, a.clone(), b.clone(), span);
                let ovf = if signed {
                    let (_, ahi) = unpack_w128(self, bc, sid, a, span);
                    let (_, bhi) = unpack_w128(self, bc, sid, b, span);
                    let (_, rhi) = unpack_w128(self, bc, sid, res.clone(), span);
                    let x1 = binary(bc, Type::U64, BinOp::BitXor, ahi.clone(), bhi, span);
                    let same = bc.value(Type::U64, Rvalue::UnaryOp { op: UnOp::BitNot, operand: x1 }, span);
                    let diff = binary(bc, Type::U64, BinOp::BitXor, ahi, rhi, span);
                    let both = binary(bc, Type::U64, BinOp::BitAnd, same, diff, span);
                    let s = binary(bc, Type::U64, BinOp::Shr, both, word(63), span);
                    binary(bc, Type::Bool, BinOp::Ne, s, u64_c(0), span)
                } else {
                    w128_lt(self, bc, sid, res.clone(), a, false, span)
                };
                (res, ovf)
            }
            "sub" => {
                let res = self.w128_wsub(bc, a.clone(), b.clone(), span);
                let ovf = if signed {
                    let (_, ahi) = unpack_w128(self, bc, sid, a, span);
                    let (_, bhi) = unpack_w128(self, bc, sid, b, span);
                    let (_, rhi) = unpack_w128(self, bc, sid, res.clone(), span);
                    let d1 = binary(bc, Type::U64, BinOp::BitXor, ahi.clone(), bhi, span);
                    let d2 = binary(bc, Type::U64, BinOp::BitXor, ahi, rhi, span);
                    let both = binary(bc, Type::U64, BinOp::BitAnd, d1, d2, span);
                    let s = binary(bc, Type::U64, BinOp::Shr, both, word(63), span);
                    binary(bc, Type::Bool, BinOp::Ne, s, u64_c(0), span)
                } else {
                    w128_lt(self, bc, sid, a, b, false, span)
                };
                (res, ovf)
            }
            "mul" => {
                let res = self.w128_wmul(bc, a.clone(), b.clone(), span);
                let az = w128_is_zero(self, bc, sid, a.clone(), span);
                let bz = w128_is_zero(self, bc, sid, b.clone(), span);
                let anyz = binary(bc, Type::Bool, BinOp::Or, az, bz, span);
                let ovf = bc.select_operand(
                    Type::Bool,
                    anyz,
                    span,
                    |_| bool_c(false),
                    |bc| {
                        if signed {
                            let min_v = self.w128_const(bc, i128::MIN as u128, span);
                            let neg1 = self.w128_const(bc, (-1i128) as u128, span);
                            let a_min = w128_eq(self, bc, sid, a.clone(), min_v.clone(), span);
                            let b_n1 = w128_eq(self, bc, sid, b.clone(), neg1.clone(), span);
                            let p1 = binary(bc, Type::Bool, BinOp::And, a_min, b_n1, span);
                            let b_min = w128_eq(self, bc, sid, b.clone(), min_v, span);
                            let a_n1 = w128_eq(self, bc, sid, a.clone(), neg1, span);
                            let p2 = binary(bc, Type::Bool, BinOp::And, b_min, a_n1, span);
                            let bad_min = binary(bc, Type::Bool, BinOp::Or, p1, p2, span);
                            bc.select_operand(
                                Type::Bool,
                                bad_min,
                                span,
                                |_| bool_c(true),
                                |bc| {
                                    let q = self.w128_div_rem(bc, res.clone(), a.clone(), true, false, span);
                                    let eq = w128_eq(self, bc, sid, q, b.clone(), span);
                                    bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: eq }, span)
                                },
                            )
                        } else {
                            let udiv = self.ensure_u128_div_rem(false);
                            let q = call_helper(bc, udiv, Type::Struct(sid), vec![res.clone(), a.clone()], span);
                            let eq = w128_eq(self, bc, sid, q, b.clone(), span);
                            bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: eq }, span)
                        }
                    },
                );
                (res, ovf)
            }
            "div" | "rem" => {
                let bz = w128_is_zero(self, bc, sid, b.clone(), span);
                let bad = if signed {
                    let min_v = self.w128_const(bc, i128::MIN as u128, span);
                    let neg1 = self.w128_const(bc, (-1i128) as u128, span);
                    let a_min = w128_eq(self, bc, sid, a.clone(), min_v, span);
                    let b_n1 = w128_eq(self, bc, sid, b.clone(), neg1, span);
                    let mn = binary(bc, Type::Bool, BinOp::And, a_min, b_n1, span);
                    binary(bc, Type::Bool, BinOp::Or, bz, mn, span)
                } else {
                    bz
                };
                let zero_w = self.w128_const(bc, 0, span);
                let out_tmp = bc.new_temp(Type::Struct(sid), span);
                let t_bb = bc.func.add_block();
                let e_bb = bc.func.add_block();
                let j_bb = bc.func.add_block();
                bc.fork(bad.clone(), t_bb, e_bb, span);
                bc.cur_block = t_bb;
                bc.emit(Statement::Assign { place: Place::local(out_tmp), rvalue: Rvalue::Use(zero_w), span });
                bc.jumps(j_bb);
                bc.cur_block = e_bb;
                let dv = self.w128_div_rem(bc, a, b, signed, op == "rem", span);
                bc.emit(Statement::Assign { place: Place::local(out_tmp), rvalue: Rvalue::Use(dv), span });
                bc.jumps(j_bb);
                bc.cur_block = j_bb;
                (Operand::Copy(Place::local(out_tmp)), bad)
            }
            _ => unreachable!("w128 op {op}"),
        }
    }

    pub(crate) fn w128_saturating(
        &mut self,
        bc: &mut BodyCtx,
        op: &str,
        a: Operand,
        b: Operand,
        signed: bool,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let (res, ovf) = self.w128_checked_arith(bc, op, a.clone(), b.clone(), signed, span);
        bc.select_operand(
            Type::Struct(sid),
            ovf,
            span,
            |bc| {
                if !signed {
                    let hi_val = if op == "sub" { 0u128 } else { u128::MAX };
                    return self.w128_const(bc, hi_val, span);
                }
                let zero = self.w128_const(bc, 0, span);
                let aneg = w128_lt(self, bc, sid, a.clone(), zero.clone(), true, span);
                let want_min = if op == "mul" {
                    let bneg = w128_lt(self, bc, sid, b.clone(), zero, true, span);
                    binary(bc, Type::Bool, BinOp::Ne, aneg, bneg, span)
                } else {
                    aneg
                };
                let min_c = self.w128_const(bc, i128::MIN as u128, span);
                let max_c = self.w128_const(bc, i128::MAX as u128, span);
                bc.select_operand(
                    Type::Struct(sid),
                    want_min,
                    span,
                    |_| min_c.clone(),
                    |_| max_c.clone(),
                )
            },
            |_| res.clone(),
        )
    }

    pub(crate) fn w128_neg(&mut self, bc: &mut BodyCtx, a: Operand, signed: bool, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        if signed {
            let min_v = self.w128_const(bc, i128::MIN as u128, span);
            let is_min = w128_eq(self, bc, sid, a.clone(), min_v, span);
            trap_on_overflow(bc, is_min, span);
        } else {
            let z = w128_is_zero(self, bc, sid, a.clone(), span);
            let nz = bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: z }, span);
            trap_on_overflow(bc, nz, span);
        }
        self.w128_wneg(bc, a, span)
    }

    pub(crate) fn w128_binary(
        &mut self,
        bc: &mut BodyCtx,
        op: BinaryOp,
        a: Operand,
        b: Operand,
        signed: bool,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let name = match op { BinaryOp::Add => "add", BinaryOp::Sub => "sub", _ => "mul" };
                let (res, ovf) = self.w128_checked_arith(bc, name, a, b, signed, span);
                trap_on_overflow(bc, ovf, span);
                res
            }
            BinaryOp::Div => self.w128_div_rem(bc, a, b, signed, false, span),
            BinaryOp::Rem => self.w128_div_rem(bc, a, b, signed, true, span),
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                let (alo, ahi) = unpack_w128(self, bc, sid, a, span);
                let (blo, bhi) = unpack_w128(self, bc, sid, b, span);
                let bop = match op { BinaryOp::BitAnd => BinOp::BitAnd, BinaryOp::BitOr => BinOp::BitOr, _ => BinOp::BitXor };
                let lo = binary(bc, Type::U64, bop, alo, blo, span);
                let hi = binary(bc, Type::U64, bop, ahi, bhi, span);
                pack_w128(bc, sid, lo, hi, span)
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                let bad = binary(bc, Type::Bool, BinOp::Ge, b.clone(), word(128), span);
                trap_on_overflow(bc, bad, span);
                if op == BinaryOp::Shl { self.w128_shl(bc, a, b, span) } else { self.w128_shr(bc, a, b, signed, span) }
            }
            BinaryOp::Eq => w128_eq(self, bc, sid, a, b, span),
            BinaryOp::Ne => {
                let eq = w128_eq(self, bc, sid, a, b, span);
                bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: eq }, span)
            }
            BinaryOp::Lt => w128_lt(self, bc, sid, a, b, signed, span),
            BinaryOp::Le => {
                let gt = w128_lt(self, bc, sid, b, a, signed, span);
                bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: gt }, span)
            }
            BinaryOp::Gt => w128_lt(self, bc, sid, b, a, signed, span),
            BinaryOp::Ge => {
                let lt = w128_lt(self, bc, sid, a, b, signed, span);
                bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: lt }, span)
            }
            _ => self.unsupported_value(span, "unsupported 128-bit operator"),
        }
    }

    pub(crate) fn w128_to_string(&mut self, bc: &mut BodyCtx, a: Operand, signed: bool, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let (etid, tid) = self.buffer_type(&Ty::String);
        let out = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::TableNew { table_id: tid, capacity: word(40) },
            span,
        });
        let zero = self.w128_const(bc, 0, span);
        let neg = if signed {
            w128_lt(self, bc, sid, a.clone(), zero.clone(), true, span)
        } else {
            bool_c(false)
        };
        let mag0 = bc.select_operand(
            Type::Struct(sid),
            neg.clone(),
            span,
            |bc| self.w128_wneg(bc, a.clone(), span),
            |_| a.clone(),
        );
        let is_z = w128_is_zero(self, bc, sid, mag0.clone(), span);
        let z_bb = bc.func.add_block();
        let nz_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.fork(is_z, z_bb, nz_bb, span);

        bc.cur_block = z_bb;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'0')) }, span);
        bc.jumps(done);

        bc.cur_block = nz_bb;
        let rev = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign {
            place: Place::local(rev),
            rvalue: Rvalue::TableNew { table_id: tid, capacity: word(40) },
            span,
        });
        let cur = bc.value_local(mag0, Type::Struct(sid), span);
        let ten = self.w128_const(bc, 10, span);
        let udiv = self.ensure_u128_div_rem(false);
        let urem = self.ensure_u128_div_rem(true);
        let head = bc.func.add_block();
        let step = bc.func.add_block();
        let after = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let cz = w128_is_zero(self, bc, sid, Operand::copy_local(cur), span);
        bc.fork(cz, after, step, span);
        bc.cur_block = step;
        let rem = call_helper(bc, urem, Type::Struct(sid), vec![Operand::copy_local(cur), ten.clone()], span);
        let (rlo, _) = unpack_w128(self, bc, sid, rem, span);
        let d_u = emit_cast(bc, CastKind::U64ToU32Checked, rlo, Type::U32, span);
        let ch = binary(bc, Type::U32, BinOp::CheckedAdd, d_u, word(u32::from(b'0')), span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(rev), value: ch }, span);
        let q = call_helper(bc, udiv, Type::Struct(sid), vec![Operand::copy_local(cur), ten], span);
        bc.emit(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(q), span });
        bc.jumps(head);

        bc.cur_block = after;
        let m_bb = bc.func.add_block();
        let rev_bb = bc.func.add_block();
        bc.fork(neg, m_bb, rev_bb, span);
        bc.cur_block = m_bb;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'-')) }, span);
        bc.jumps(rev_bb);

        bc.cur_block = rev_bb;
        let rlen = bc.value(Type::U32, Rvalue::TableLen { table: Place::local(rev) }, span);
        let ri = bc.value_local(rlen, Type::U32, span);
        let rh = bc.func.add_block();
        let rb = bc.func.add_block();
        let drop_rev = bc.func.add_block();
        bc.jumps(rh);
        bc.cur_block = rh;
        let more = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(ri), word(0), span);
        bc.fork(more, rb, drop_rev, span);
        bc.cur_block = rb;
        let nri = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(ri), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(ri), rvalue: Rvalue::Use(nri.clone()), span });
        let ch = bc.value(Type::U32, Rvalue::TableGetAt { table: Place::local(rev), dense_index: nri }, span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: ch }, span);
        bc.jumps(rh);
        bc.cur_block = drop_rev;
        bc.emit(Statement::Drop { place: Place::local(rev), span });
        bc.jumps(done);

        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }
}
