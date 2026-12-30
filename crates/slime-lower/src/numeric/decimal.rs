//! On-demand pure-MIR exact base-10 `Decimal` (`i128` mantissa, scale `0..=38`).
//!
//! Zero binary floating-point intermediates anywhere: money stays exact across
//! VM, Cranelift JIT, native LLVM `O0`/`O3`, and freestanding Wasm32 `O0`/`Oz`.
use super::half_float::{call_helper, emit_ret, finish_helper, lookup_helper, start_helper};
use super::wide128::{pack_w128, u64_c, unpack_w128, w128_lt};
use super::*;

pub(crate) const MAX_SCALE: u32 = 38;

fn pack_dec(bc: &mut BodyCtx, did: StructId, lo: Operand, hi: Operand, scale: Operand, span: MirSpan) -> Operand {
    bc.value(
        Type::Struct(did),
        Rvalue::Aggregate { kind: AggregateKind::Struct(did), operands: vec![lo, hi, scale] },
        span,
    )
}

fn unpack_dec(ctx: &MirLowerCtx<'_>, bc: &mut BodyCtx, did: StructId, val: Operand, span: MirSpan) -> (Operand, Operand, Operand) {
    let tmp = bc.value_local(val, Type::Struct(did), span);
    (
        ctx.read_place_op(&bc.func, Place::local(tmp).field(0)),
        ctx.read_place_op(&bc.func, Place::local(tmp).field(1)),
        ctx.read_place_op(&bc.func, Place::local(tmp).field(2)),
    )
}

fn select_pair(
    bc: &mut BodyCtx,
    ty_a: Type,
    ty_b: Type,
    cond: Operand,
    span: MirSpan,
    then_fn: impl FnOnce(&mut BodyCtx) -> (Operand, Operand),
    else_fn: impl FnOnce(&mut BodyCtx) -> (Operand, Operand),
) -> (Operand, Operand) {
    let out_a = bc.new_temp(ty_a, span);
    let out_b = bc.new_temp(ty_b, span);
    let t_bb = bc.func.add_block();
    let e_bb = bc.func.add_block();
    let j_bb = bc.func.add_block();
    bc.fork(cond, t_bb, e_bb, span);
    bc.cur_block = t_bb;
    let (ta, tb) = then_fn(bc);
    bc.emit(Statement::Assign { place: Place::local(out_a), rvalue: Rvalue::Use(ta), span });
    bc.emit(Statement::Assign { place: Place::local(out_b), rvalue: Rvalue::Use(tb), span });
    bc.jumps(j_bb);
    bc.cur_block = e_bb;
    let (ea, eb) = else_fn(bc);
    bc.emit(Statement::Assign { place: Place::local(out_a), rvalue: Rvalue::Use(ea), span });
    bc.emit(Statement::Assign { place: Place::local(out_b), rvalue: Rvalue::Use(eb), span });
    bc.jumps(j_bb);
    bc.cur_block = j_bb;
    (Operand::Copy(Place::local(out_a)), Operand::Copy(Place::local(out_b)))
}

fn opt_none(bc: &mut BodyCtx, eid: EnumId, span: MirSpan) -> Operand {
    bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span)
}

fn opt_some(bc: &mut BodyCtx, eid: EnumId, val: Operand, span: MirSpan) -> Operand {
    bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val] }, span)
}

impl MirLowerCtx<'_> {
    pub(crate) fn ensure_decimal_struct(&mut self) -> StructId {
        if let Some(s) = self.module.structs.iter().find(|s| s.name == "__SlimeDecimal") {
            return s.id;
        }
        let sp = MirSpan::synthetic();
        self.module.add_struct(StructDef {
            id: StructId(0),
            name: "__SlimeDecimal".to_owned(),
            fields: vec![
                FieldDef { name: "lo".to_owned(), ty: Type::U64, span: sp, default_value: None },
                FieldDef { name: "hi".to_owned(), ty: Type::U64, span: sp, default_value: None },
                FieldDef { name: "scale".to_owned(), ty: Type::U32, span: sp, default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp,
        })
    }

    pub(crate) fn ensure_pow10_u128(&mut self) -> FuncId {
        let name = "__slime_pow10_u128";
        if let Some(fid) = lookup_helper(self, name) {
            return fid;
        }
        let sid = self.ensure_wide128_struct();
        let sp = MirSpan::synthetic();
        let (fid, mut bc, pl) = start_helper(self, name, &[("k", Type::U32)], Type::Struct(sid));
        let k = Operand::copy_local(pl[0]);
        let one = self.w128_const(&mut bc, 1, sp);
        let ten = self.w128_const(&mut bc, 10, sp);
        let acc = bc.value_local(one, Type::Struct(sid), sp);
        let i = bc.value_local(word(0), Type::U32, sp);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let more = binary(&mut bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), k, sp);
        bc.fork(more, body, done, sp);
        bc.cur_block = body;
        let next = self.w128_wmul(&mut bc, Operand::copy_local(acc), ten, sp);
        bc.emit(Statement::Assign { place: Place::local(acc), rvalue: Rvalue::Use(next), span: sp });
        let ni = binary(&mut bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), sp);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni), span: sp });
        bc.jumps(head);
        bc.cur_block = done;
        emit_ret(&mut bc, Operand::copy_local(acc), sp);
        finish_helper(self, fid, bc);
        fid
    }

    fn dec_round_should_inc(
        &mut self,
        bc: &mut BodyCtx,
        q: Operand,
        rem: Operand,
        divisor: Operand,
        mode: Operand,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let two = self.w128_const(bc, 2, span);
        let udiv = self.ensure_u128_div_rem(false);
        let urem = self.ensure_u128_div_rem(true);
        let half = call_helper(bc, udiv, Type::Struct(sid), vec![divisor.clone(), two.clone()], span);
        let odd_d = call_helper(bc, urem, Type::Struct(sid), vec![divisor, two], span);
        let (od_lo, _) = unpack_w128(self, bc, sid, odd_d, span);
        let d_even = binary(bc, Type::Bool, BinOp::Eq, od_lo, u64_c(0), span);
        let gt_half = w128_lt(self, bc, sid, half.clone(), rem.clone(), false, span);
        let (rlo, rhi) = unpack_w128(self, bc, sid, rem, span);
        let (hlo, hhi) = unpack_w128(self, bc, sid, half, span);
        let e0 = binary(bc, Type::Bool, BinOp::Eq, rlo, hlo, span);
        let e1 = binary(bc, Type::Bool, BinOp::Eq, rhi, hhi, span);
        let eq_half = binary(bc, Type::Bool, BinOp::And, e0, e1, span);
        let exact_tie = binary(bc, Type::Bool, BinOp::And, eq_half, d_even, span);
        let is_trunc = binary(bc, Type::Bool, BinOp::Eq, mode.clone(), word(2), span);
        bc.select_operand(
            Type::Bool,
            is_trunc,
            span,
            |_| Operand::Const(ConstValue::Bool(false)),
            |bc| {
                let is_half_up = binary(bc, Type::Bool, BinOp::Eq, mode.clone(), word(1), span);
                let up_tie = bc.select_operand(
                    Type::Bool,
                    is_half_up,
                    span,
                    |_| exact_tie.clone(),
                    |bc| {
                        let (qlo, _) = unpack_w128(self, bc, sid, q.clone(), span);
                        let q_bit = binary(bc, Type::U64, BinOp::BitAnd, qlo, u64_c(1), span);
                        let q_odd = binary(bc, Type::Bool, BinOp::Ne, q_bit, u64_c(0), span);
                        binary(bc, Type::Bool, BinOp::And, exact_tie.clone(), q_odd, span)
                    },
                );
                binary(bc, Type::Bool, BinOp::Or, gt_half.clone(), up_tie, span)
            },
        )
    }

    /// Pack `(mag, neg, scale)` into `Option<Decimal>` checking `i128` range.
    fn dec_finish_signed(
        &mut self,
        bc: &mut BodyCtx,
        mag: Operand,
        neg: Operand,
        scale: Operand,
        span: MirSpan,
    ) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let lim_neg = self.w128_const(bc, (i128::MAX as u128) + 1, span);
        let lim_pos = self.w128_const(bc, i128::MAX as u128, span);
        let limit = bc.select_operand(
            Type::Struct(sid),
            neg.clone(),
            span,
            |_| lim_neg.clone(),
            |_| lim_pos.clone(),
        );
        let ovf = w128_lt(self, bc, sid, limit, mag.clone(), false, span);
        bc.select_operand(
            Type::Enum(eid),
            ovf,
            span,
            |bc| opt_none(bc, eid, span),
            |bc| {
                let signed_m = bc.select_operand(
                    Type::Struct(sid),
                    neg.clone(),
                    span,
                    |bc| self.w128_wneg(bc, mag.clone(), span),
                    |_| mag.clone(),
                );
                let (lo, hi) = unpack_w128(self, bc, sid, signed_m, span);
                let dec = pack_dec(bc, did, lo, hi, scale.clone(), span);
                opt_some(bc, eid, dec, span)
            },
        )
    }

    pub(crate) fn dec_cmp(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let pow_fid = self.ensure_pow10_u128();
        let udiv = self.ensure_u128_div_rem(false);
        let urem = self.ensure_u128_div_rem(true);
        let (alo, ahi, sa) = unpack_dec(self, bc, did, a, span);
        let (blo, bhi, sb) = unpack_dec(self, bc, did, b, span);
        let ma = pack_w128(bc, sid, alo, ahi, span);
        let mb = pack_w128(bc, sid, blo, bhi, span);
        let zero = self.w128_const(bc, 0, span);
        let a_zero = {
            let (l, h) = unpack_w128(self, bc, sid, ma.clone(), span);
            let o = binary(bc, Type::U64, BinOp::BitOr, l, h, span);
            binary(bc, Type::Bool, BinOp::Eq, o, u64_c(0), span)
        };
        let b_zero = {
            let (l, h) = unpack_w128(self, bc, sid, mb.clone(), span);
            let o = binary(bc, Type::U64, BinOp::BitOr, l, h, span);
            binary(bc, Type::Bool, BinOp::Eq, o, u64_c(0), span)
        };
        let aneg = w128_lt(self, bc, sid, ma.clone(), zero.clone(), true, span);
        let bneg = w128_lt(self, bc, sid, mb.clone(), zero, true, span);
        let both_z = binary(bc, Type::Bool, BinOp::And, a_zero, b_zero, span);
        bc.select_operand(
            Type::I32,
            both_z,
            span,
            |_| Operand::Const(ConstValue::I32(0)),
            |bc| {
                let diff_sign = binary(bc, Type::Bool, BinOp::Ne, aneg.clone(), bneg.clone(), span);
                bc.select_operand(
                    Type::I32,
                    diff_sign,
                    span,
                    |bc| bc.select_operand(Type::I32, aneg.clone(), span, |_| Operand::Const(ConstValue::I32(-1)), |_| Operand::Const(ConstValue::I32(1))),
                    |bc| {
                        let ua = bc.select_operand(Type::Struct(sid), aneg.clone(), span, |bc| self.w128_wneg(bc, ma.clone(), span), |_| ma.clone());
                        let ub = bc.select_operand(Type::Struct(sid), bneg.clone(), span, |bc| self.w128_wneg(bc, mb.clone(), span), |_| mb.clone());
                        let pa = call_helper(bc, pow_fid, Type::Struct(sid), vec![sa.clone()], span);
                        let pb = call_helper(bc, pow_fid, Type::Struct(sid), vec![sb.clone()], span);
                        let qa = call_helper(bc, udiv, Type::Struct(sid), vec![ua.clone(), pa.clone()], span);
                        let qb = call_helper(bc, udiv, Type::Struct(sid), vec![ub.clone(), pb.clone()], span);
                        let qa_lt = w128_lt(self, bc, sid, qa.clone(), qb.clone(), false, span);
                        let qb_lt = w128_lt(self, bc, sid, qb, qa, false, span);
                        let mag_cmp = bc.select_operand(
                            Type::I32,
                            qa_lt,
                            span,
                            |_| Operand::Const(ConstValue::I32(-1)),
                            |bc| bc.select_operand(
                                Type::I32,
                                qb_lt,
                                span,
                                |_| Operand::Const(ConstValue::I32(1)),
                                |bc| {
                                    let ra = call_helper(bc, urem, Type::Struct(sid), vec![ua.clone(), pa.clone()], span);
                                    let rb = call_helper(bc, urem, Type::Struct(sid), vec![ub.clone(), pb.clone()], span);
                                    let sa_lt = binary(bc, Type::Bool, BinOp::Lt, sa.clone(), sb.clone(), span);
                                    // Compare aligned remainders (< 10^38, never overflows u128).
                                    let sfa = bc.select_operand(
                                        Type::Struct(sid),
                                        sa_lt,
                                        span,
                                        |bc| {
                                            let d = binary(bc, Type::U32, BinOp::CheckedSub, sb.clone(), sa.clone(), span);
                                            let f = call_helper(bc, pow_fid, Type::Struct(sid), vec![d], span);
                                            self.w128_wmul(bc, ra.clone(), f, span)
                                        },
                                        |_| ra.clone(),
                                    );
                                    let sb_lt = binary(bc, Type::Bool, BinOp::Lt, sb.clone(), sa.clone(), span);
                                    let sfb = bc.select_operand(
                                        Type::Struct(sid),
                                        sb_lt,
                                        span,
                                        |bc| {
                                            let d = binary(bc, Type::U32, BinOp::CheckedSub, sa.clone(), sb.clone(), span);
                                            let f = call_helper(bc, pow_fid, Type::Struct(sid), vec![d], span);
                                            self.w128_wmul(bc, rb.clone(), f, span)
                                        },
                                        |_| rb.clone(),
                                    );
                                    let flt = w128_lt(self, bc, sid, sfa.clone(), sfb.clone(), false, span);
                                    let fgt = w128_lt(self, bc, sid, sfb, sfa, false, span);
                                    bc.select_operand(
                                        Type::I32,
                                        flt,
                                        span,
                                        |_| Operand::Const(ConstValue::I32(-1)),
                                        |bc| bc.select_operand(Type::I32, fgt, span, |_| Operand::Const(ConstValue::I32(1)), |_| Operand::Const(ConstValue::I32(0))),
                                    )
                                },
                            ),
                        );
                        bc.select_operand(
                            Type::I32,
                            aneg.clone(),
                            span,
                            |bc| bc.value(Type::I32, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: mag_cmp.clone() }, span),
                            |_| mag_cmp.clone(),
                        )
                    },
                )
            },
        )
    }

    fn dec_try_add_sub(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, is_sub: bool, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let pow_fid = self.ensure_pow10_u128();
        let (alo, ahi, sa) = unpack_dec(self, bc, did, a, span);
        let (blo, bhi, sb) = unpack_dec(self, bc, did, b, span);
        let ma = pack_w128(bc, sid, alo, ahi, span);
        let mb = pack_w128(bc, sid, blo, bhi, span);
        let sa_lt = binary(bc, Type::Bool, BinOp::Lt, sa.clone(), sb.clone(), span);
        let target_s = bc.select_operand(Type::U32, sa_lt.clone(), span, |_| sb.clone(), |_| sa.clone());
        let (scaled_a, ovf_a) = select_pair(
            bc,
            Type::Struct(sid),
            Type::Bool,
            sa_lt.clone(),
            span,
            |bc| {
                let d = binary(bc, Type::U32, BinOp::CheckedSub, sb.clone(), sa.clone(), span);
                let f = call_helper(bc, pow_fid, Type::Struct(sid), vec![d], span);
                self.w128_checked_arith(bc, "mul", ma.clone(), f, true, span)
            },
            |_| (ma.clone(), Operand::Const(ConstValue::Bool(false))),
        );
        let sb_lt = binary(bc, Type::Bool, BinOp::Lt, sb.clone(), sa.clone(), span);
        let (scaled_b, ovf_b) = select_pair(
            bc,
            Type::Struct(sid),
            Type::Bool,
            sb_lt,
            span,
            |bc| {
                let d = binary(bc, Type::U32, BinOp::CheckedSub, sa.clone(), sb.clone(), span);
                let f = call_helper(bc, pow_fid, Type::Struct(sid), vec![d], span);
                self.w128_checked_arith(bc, "mul", mb.clone(), f, true, span)
            },
            |_| (mb.clone(), Operand::Const(ConstValue::Bool(false))),
        );
        let pre_ovf = binary(bc, Type::Bool, BinOp::Or, ovf_a, ovf_b, span);
        bc.select_operand(
            Type::Enum(eid),
            pre_ovf,
            span,
            |bc| opt_none(bc, eid, span),
            |bc| {
                let op = if is_sub { "sub" } else { "add" };
                let (res, ovf) = self.w128_checked_arith(bc, op, scaled_a.clone(), scaled_b.clone(), true, span);
                bc.select_operand(
                    Type::Enum(eid),
                    ovf,
                    span,
                    |bc| opt_none(bc, eid, span),
                    |bc| {
                        let (rlo, rhi) = unpack_w128(self, bc, sid, res.clone(), span);
                        let dec = pack_dec(bc, did, rlo, rhi, target_s.clone(), span);
                        opt_some(bc, eid, dec, span)
                    },
                )
            },
        )
    }

    pub(crate) fn dec_add_sub(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, is_sub: bool, span: MirSpan) -> Operand {
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let first = self.dec_try_add_sub(bc, a.clone(), b.clone(), is_sub, span);
        let first_loc = bc.value_local(first, Type::Enum(eid), span);
        let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(first_loc)), span);
        let ok = binary(bc, Type::Bool, BinOp::Eq, tag, word(1), span);
        bc.select_operand(
            Type::Enum(eid),
            ok,
            span,
            |_| Operand::Copy(Place::local(first_loc)),
            |bc| {
                let na = self.dec_normalize(bc, a.clone(), span);
                let nb = self.dec_normalize(bc, b.clone(), span);
                self.dec_try_add_sub(bc, na, nb, is_sub, span)
            },
        )
    }

    pub(crate) fn dec_mul(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let (alo, ahi, sa) = unpack_dec(self, bc, did, a, span);
        let (blo, bhi, sb) = unpack_dec(self, bc, did, b, span);
        let ma = pack_w128(bc, sid, alo, ahi, span);
        let mb = pack_w128(bc, sid, blo, bhi, span);
        let (prod, ovf) = self.w128_checked_arith(bc, "mul", ma, mb, true, span);
        bc.select_operand(
            Type::Enum(eid),
            ovf,
            span,
            |bc| opt_none(bc, eid, span),
            |bc| {
                let _f1 = binary(bc, Type::U32, BinOp::CheckedAdd, sa.clone(), sb.clone(), span);
                let total_s = bc.value_local(_f1, Type::U32, span);
                let cur = bc.value_local(prod.clone(), Type::Struct(sid), span);
                let ten = self.w128_const(bc, 10, span);
                let udiv = self.ensure_u128_div_rem(false);
                let urem = self.ensure_u128_div_rem(true);
                let zero = self.w128_const(bc, 0, span);
                let neg = w128_lt(self, bc, sid, prod.clone(), zero, true, span);
                let mag_val = bc.select_operand(Type::Struct(sid), neg.clone(), span, |bc| self.w128_wneg(bc, prod.clone(), span), |_| prod.clone());
                let mag = bc.value_local(mag_val, Type::Struct(sid), span);
                let head = bc.func.add_block();
                let check_z = bc.func.add_block();
                let step = bc.func.add_block();
                let after = bc.func.add_block();
                bc.jumps(head);
                bc.cur_block = head;
                let too_big = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(total_s), word(MAX_SCALE), span);
                bc.fork(too_big, check_z, after, span);
                bc.cur_block = check_z;
                let rem = call_helper(bc, urem, Type::Struct(sid), vec![Operand::copy_local(mag), ten.clone()], span);
                let (rlo, rhi) = unpack_w128(self, bc, sid, rem, span);
                let _f2 = binary(bc, Type::U64, BinOp::BitOr, rlo, rhi, span);
                let rz = binary(bc, Type::Bool, BinOp::Eq, _f2, u64_c(0), span);
                bc.fork(rz, step, after, span);
                bc.cur_block = step;
                let q = call_helper(bc, udiv, Type::Struct(sid), vec![Operand::copy_local(mag), ten.clone()], span);
                bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(q), span });
                let ns = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(total_s), word(1), span);
                bc.emit(Statement::Assign { place: Place::local(total_s), rvalue: Rvalue::Use(ns), span });
                bc.jumps(head);
                bc.cur_block = after;
                let _ = cur;
                let still_big = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(total_s), word(MAX_SCALE), span);
                bc.select_operand(
                    Type::Enum(eid),
                    still_big,
                    span,
                    |bc| opt_none(bc, eid, span),
                    |bc| self.dec_finish_signed(bc, Operand::copy_local(mag), neg.clone(), Operand::copy_local(total_s), span),
                )
            },
        )
    }

    pub(crate) fn dec_div(&mut self, bc: &mut BodyCtx, a: Operand, b: Operand, target_s: Operand, mode: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let (alo, ahi, sa) = unpack_dec(self, bc, did, a, span);
        let (blo, bhi, sb) = unpack_dec(self, bc, did, b, span);
        let ma = pack_w128(bc, sid, alo, ahi, span);
        let mb = pack_w128(bc, sid, blo, bhi, span);
        let zero = self.w128_const(bc, 0, span);
        let (mbl, mbh) = unpack_w128(self, bc, sid, mb.clone(), span);
        let _f3 = binary(bc, Type::U64, BinOp::BitOr, mbl, mbh, span);
        let b_zero = binary(bc, Type::Bool, BinOp::Eq, _f3, u64_c(0), span);
        let bad_s = binary(bc, Type::Bool, BinOp::Gt, target_s.clone(), word(MAX_SCALE), span);
        let bad = binary(bc, Type::Bool, BinOp::Or, b_zero, bad_s, span);
        bc.select_operand(
            Type::Enum(eid),
            bad,
            span,
            |bc| opt_none(bc, eid, span),
            |bc| {
                let aneg = w128_lt(self, bc, sid, ma.clone(), zero.clone(), true, span);
                let bneg = w128_lt(self, bc, sid, mb.clone(), zero.clone(), true, span);
                let ua = bc.select_operand(Type::Struct(sid), aneg.clone(), span, |bc| self.w128_wneg(bc, ma.clone(), span), |_| ma.clone());
                let ub = bc.select_operand(Type::Struct(sid), bneg.clone(), span, |bc| self.w128_wneg(bc, mb.clone(), span), |_| mb.clone());
                let res_neg = binary(bc, Type::Bool, BinOp::Ne, aneg, bneg, span);
                let num_s = binary(bc, Type::U32, BinOp::CheckedAdd, target_s.clone(), sb.clone(), span);
                let udiv = self.ensure_u128_div_rem(false);
                let urem = self.ensure_u128_div_rem(true);
                let q_init = call_helper(bc, udiv, Type::Struct(sid), vec![ua.clone(), ub.clone()], span);
                let q = bc.value_local(q_init, Type::Struct(sid), span);
                let r_init = call_helper(bc, urem, Type::Struct(sid), vec![ua, ub.clone()], span);
                let r = bc.value_local(r_init, Type::Struct(sid), span);
                let ovf_flag = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
                let ten = self.w128_const(bc, 10, span);
                let one = self.w128_const(bc, 1, span);
                // If num_s >= sa: shift decimal point right (target_s + sb - sa) times.
                let up = binary(bc, Type::Bool, BinOp::Ge, num_s.clone(), sa.clone(), span);
                let up_bb = bc.func.add_block();
                let dn_bb = bc.func.add_block();
                let round_bb = bc.func.add_block();
                bc.fork(up, up_bb, dn_bb, span);

                bc.cur_block = up_bb;
                let _f4 = binary(bc, Type::U32, BinOp::CheckedSub, num_s.clone(), sa.clone(), span);
                let steps = bc.value_local(_f4, Type::U32, span);
                let uh = bc.func.add_block();
                let ub_blk = bc.func.add_block();
                let u_ovf = bc.func.add_block();
                let u_ok = bc.func.add_block();
                bc.jumps(uh);
                bc.cur_block = uh;
                let more = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(steps), word(0), span);
                bc.fork(more, ub_blk, round_bb, span);
                bc.cur_block = ub_blk;
                let (q10, qov) = self.w128_checked_arith(bc, "mul", Operand::copy_local(q), ten.clone(), false, span);
                bc.fork(qov, u_ovf, u_ok, span);
                bc.cur_block = u_ovf;
                bc.emit(Statement::Assign { place: Place::local(ovf_flag), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
                bc.jumps(round_bb);
                bc.cur_block = u_ok;
                // Compute (r * 10) / ub and (r * 10) % ub overflow-safely via 10 repeated mod-doublings/adds.
                let d_acc = bc.value_local(zero.clone(), Type::Struct(sid), span);
                let r_acc = bc.value_local(zero.clone(), Type::Struct(sid), span);
                let cnt = bc.value_local(word(0), Type::U32, span);
                let mh = bc.func.add_block();
                let mb_blk = bc.func.add_block();
                let m_done = bc.func.add_block();
                bc.jumps(mh);
                bc.cur_block = mh;
                let mmore = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(cnt), word(10), span);
                bc.fork(mmore, mb_blk, m_done, span);
                bc.cur_block = mb_blk;
                let sum_r = self.w128_wadd(bc, Operand::copy_local(r_acc), Operand::copy_local(r), span);
                let wrap_r = w128_lt(self, bc, sid, sum_r.clone(), Operand::copy_local(r_acc), false, span);
                let ge_ub = {
                    let lt = w128_lt(self, bc, sid, sum_r.clone(), ub.clone(), false, span);
                    let not_lt = bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: lt }, span);
                    binary(bc, Type::Bool, BinOp::Or, wrap_r, not_lt, span)
                };
                let nr = bc.select_operand(Type::Struct(sid), ge_ub.clone(), span, |bc| self.w128_wsub(bc, sum_r.clone(), ub.clone(), span), |_| sum_r.clone());
                let nd = bc.select_operand(Type::Struct(sid), ge_ub, span, |bc| self.w128_wadd(bc, Operand::copy_local(d_acc), one.clone(), span), |_| Operand::copy_local(d_acc));
                bc.emit(Statement::Assign { place: Place::local(r_acc), rvalue: Rvalue::Use(nr), span });
                bc.emit(Statement::Assign { place: Place::local(d_acc), rvalue: Rvalue::Use(nd), span });
                let nc = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(cnt), word(1), span);
                bc.emit(Statement::Assign { place: Place::local(cnt), rvalue: Rvalue::Use(nc), span });
                bc.jumps(mh);
                bc.cur_block = m_done;
                let (nq, qov2) = self.w128_checked_arith(bc, "add", q10, Operand::copy_local(d_acc), false, span);
                let u_add_ok = bc.func.add_block();
                bc.fork(qov2, u_ovf, u_add_ok, span);
                bc.cur_block = u_add_ok;
                bc.emit(Statement::Assign { place: Place::local(q), rvalue: Rvalue::Use(nq), span });
                bc.emit(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Use(Operand::copy_local(r_acc)), span });
                let nst = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(steps), word(1), span);
                bc.emit(Statement::Assign { place: Place::local(steps), rvalue: Rvalue::Use(nst), span });
                bc.jumps(uh);

                bc.cur_block = dn_bb;
                // num_s < sa: divide q further by 10^(sa - num_s), tracking nonzero lost remainder.
                let _f5 = binary(bc, Type::U32, BinOp::CheckedSub, sa.clone(), num_s, span);
                let dsteps = bc.value_local(_f5, Type::U32, span);
                let (rl0, rh0) = unpack_w128(self, bc, sid, Operand::copy_local(r), span);
                let ro0 = binary(bc, Type::U64, BinOp::BitOr, rl0, rh0, span);
                let st0 = binary(bc, Type::Bool, BinOp::Ne, ro0, u64_c(0), span);
                let sticky = bc.value_local(st0, Type::Bool, span);
                let dh = bc.func.add_block();
                let db = bc.func.add_block();
                let d_fin = bc.func.add_block();
                bc.jumps(dh);
                bc.cur_block = dh;
                let dmore = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(dsteps), word(0), span);
                bc.fork(dmore, db, d_fin, span);
                bc.cur_block = db;
                let last_r = call_helper(bc, urem, Type::Struct(sid), vec![Operand::copy_local(q), ten.clone()], span);
                let next_q = call_helper(bc, udiv, Type::Struct(sid), vec![Operand::copy_local(q), ten.clone()], span);
                let is_last = binary(bc, Type::Bool, BinOp::Eq, Operand::copy_local(dsteps), word(1), span);
                let lrz = {
                    let (ll, lh) = unpack_w128(self, bc, sid, last_r.clone(), span);
                    let lo_or = binary(bc, Type::U64, BinOp::BitOr, ll, lh, span);
                    binary(bc, Type::Bool, BinOp::Ne, lo_or, u64_c(0), span)
                };
                // Only strictly earlier discarded digits contribute to `sticky`;
                // the final digit becomes `r` itself and is tested against half.
                let not_last = bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: is_last.clone() }, span);
                let earlier_nz = binary(bc, Type::Bool, BinOp::And, not_last, lrz, span);
                let new_r = bc.select_operand(Type::Struct(sid), is_last, span, |_| last_r.clone(), |_| Operand::copy_local(r));
                let new_st = binary(bc, Type::Bool, BinOp::Or, Operand::copy_local(sticky), earlier_nz, span);
                bc.emit(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Use(new_r), span });
                bc.emit(Statement::Assign { place: Place::local(q), rvalue: Rvalue::Use(next_q), span });
                bc.emit(Statement::Assign { place: Place::local(sticky), rvalue: Rvalue::Use(new_st), span });
                let nds = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(dsteps), word(1), span);
                bc.emit(Statement::Assign { place: Place::local(dsteps), rvalue: Rvalue::Use(nds), span });
                bc.jumps(dh);
                bc.cur_block = d_fin;
                // Round against divisor 10 using r (and sticky if non-zero pushes tie strictly above half).
                let inc = self.dec_round_should_inc(bc, Operand::copy_local(q), Operand::copy_local(r), ten.clone(), mode.clone(), span);
                let five = self.w128_const(bc, 5, span);
                let eq5 = {
                    let (rl, rh) = unpack_w128(self, bc, sid, Operand::copy_local(r), span);
                    let (fl, fh) = unpack_w128(self, bc, sid, five, span);
                    let el = binary(bc, Type::Bool, BinOp::Eq, rl, fl, span);
                    let eh = binary(bc, Type::Bool, BinOp::Eq, rh, fh, span);
                    binary(bc, Type::Bool, BinOp::And, el, eh, span)
                };
                let _f6 = binary(bc, Type::Bool, BinOp::Ne, mode.clone(), word(2), span);
                let _f7 = binary(bc, Type::Bool, BinOp::And, Operand::copy_local(sticky), eq5, span);
                let stick_up = binary(bc, Type::Bool, BinOp::And, _f7, _f6, span);
                let do_inc = binary(bc, Type::Bool, BinOp::Or, inc, stick_up, span);
                let rq = bc.select_operand(Type::Struct(sid), do_inc, span, |bc| self.w128_wadd(bc, Operand::copy_local(q), one.clone(), span), |_| Operand::copy_local(q));
                let _ = rq;
                bc.emit(Statement::Assign { place: Place::local(q), rvalue: Rvalue::Use(rq), span });
                bc.emit(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Use(zero.clone()), span });
                bc.jumps(round_bb);

                bc.cur_block = round_bb;
                bc.select_operand(
                    Type::Enum(eid),
                    Operand::copy_local(ovf_flag),
                    span,
                    |bc| opt_none(bc, eid, span),
                    |bc| {
                        let inc = self.dec_round_should_inc(bc, Operand::copy_local(q), Operand::copy_local(r), ub.clone(), mode.clone(), span);
                        let (rq, rovf) = select_pair(
                            bc,
                            Type::Struct(sid),
                            Type::Bool,
                            inc,
                            span,
                            |bc| self.w128_checked_arith(bc, "add", Operand::copy_local(q), one.clone(), false, span),
                            |_| (Operand::copy_local(q), Operand::Const(ConstValue::Bool(false))),
                        );
                        bc.select_operand(
                            Type::Enum(eid),
                            rovf,
                            span,
                            |bc| opt_none(bc, eid, span),
                            |bc| self.dec_finish_signed(bc, rq.clone(), res_neg.clone(), target_s.clone(), span),
                        )
                    },
                )
            },
        )
    }

    pub(crate) fn dec_round_to(&mut self, bc: &mut BodyCtx, a: Operand, target_s: Operand, mode: Operand, span: MirSpan) -> Operand {
        let one = pack_dec(bc, self.ensure_decimal_struct(), u64_c(1), u64_c(0), word(0), span);
        self.dec_div(bc, a, one, target_s, mode, span)
    }

    pub(crate) fn dec_normalize(&mut self, bc: &mut BodyCtx, a: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let (lo, hi, sc) = unpack_dec(self, bc, did, a, span);
        let m = pack_w128(bc, sid, lo, hi, span);
        let zero = self.w128_const(bc, 0, span);
        let neg = w128_lt(self, bc, sid, m.clone(), zero, true, span);
        let mag_v = bc.select_operand(Type::Struct(sid), neg.clone(), span, |bc| self.w128_wneg(bc, m.clone(), span), |_| m.clone());
        let mag = bc.value_local(mag_v, Type::Struct(sid), span);
        let s = bc.value_local(sc, Type::U32, span);
        let ten = self.w128_const(bc, 10, span);
        let udiv = self.ensure_u128_div_rem(false);
        let urem = self.ensure_u128_div_rem(true);
        let is_z = {
            let (ml, mh) = unpack_w128(self, bc, sid, Operand::copy_local(mag), span);
            let mo = binary(bc, Type::U64, BinOp::BitOr, ml, mh, span);
            binary(bc, Type::Bool, BinOp::Eq, mo, u64_c(0), span)
        };
        let z_bb = bc.func.add_block();
        let loop_h = bc.func.add_block();
        let chk = bc.func.add_block();
        let step = bc.func.add_block();
        let done = bc.func.add_block();
        bc.fork(is_z, z_bb, loop_h, span);
        bc.cur_block = z_bb;
        bc.emit(Statement::Assign { place: Place::local(s), rvalue: Rvalue::Use(word(0)), span });
        bc.jumps(done);
        bc.cur_block = loop_h;
        let gt0 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(s), word(0), span);
        bc.fork(gt0, chk, done, span);
        bc.cur_block = chk;
        let rem = call_helper(bc, urem, Type::Struct(sid), vec![Operand::copy_local(mag), ten.clone()], span);
        let (rl, rh) = unpack_w128(self, bc, sid, rem, span);
        let _f8 = binary(bc, Type::U64, BinOp::BitOr, rl, rh, span);
        let rz = binary(bc, Type::Bool, BinOp::Eq, _f8, u64_c(0), span);
        bc.fork(rz, step, done, span);
        bc.cur_block = step;
        let q = call_helper(bc, udiv, Type::Struct(sid), vec![Operand::copy_local(mag), ten.clone()], span);
        bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(q), span });
        let ns = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(s), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(s), rvalue: Rvalue::Use(ns), span });
        bc.jumps(loop_h);
        bc.cur_block = done;
        let out_m = bc.select_operand(Type::Struct(sid), neg, span, |bc| self.w128_wneg(bc, Operand::copy_local(mag), span), |_| Operand::copy_local(mag));
        let (olo, ohi) = unpack_w128(self, bc, sid, out_m, span);
        pack_dec(bc, did, olo, ohi, Operand::copy_local(s), span)
    }

    pub(crate) fn dec_from_str(&mut self, bc: &mut BodyCtx, s_op: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        let st = bc.value_local(s_op, text_type(), span);
        let len = bc.value(Type::U32, Rvalue::Len(Place::local(st)), span);
        let empty = binary(bc, Type::Bool, BinOp::Eq, len.clone(), word(0), span);
        let bad_bb = bc.func.add_block();
        let start_bb = bc.func.add_block();
        let done = bc.func.add_block();
        let out = bc.new_temp(Type::Enum(eid), span);
        bc.fork(empty, bad_bb, start_bb, span);

        bc.cur_block = start_bb;
        let i = bc.value_local(word(0), Type::U32, span);
        let neg = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
        let saw_dot = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
        let saw_digit = bc.value_local(Operand::Const(ConstValue::Bool(false)), Type::Bool, span);
        let scale = bc.value_local(word(0), Type::U32, span);
        let mag_init = self.w128_const(bc, 0, span);
        let mag = bc.value_local(mag_init, Type::Struct(sid), span);
        let ten = self.w128_const(bc, 10, span);
        let idx0 = bc.value_local(word(0), Type::U32, span);
        let c0 = self.read_place_op(&bc.func, Place::local(st).index(idx0));
        let is_minus = binary(bc, Type::Bool, BinOp::Eq, c0.clone(), word(u32::from(b'-')), span);
        let is_plus = binary(bc, Type::Bool, BinOp::Eq, c0, word(u32::from(b'+')), span);
        let has_sign = binary(bc, Type::Bool, BinOp::Or, is_minus.clone(), is_plus, span);
        let ni0 = bc.select_operand(Type::U32, has_sign, span, |_| word(1), |_| word(0));
        bc.emit(Statement::Assign { place: Place::local(neg), rvalue: Rvalue::Use(is_minus), span });
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni0), span });

        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let fin = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let more = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), len.clone(), span);
        bc.fork(more, body, fin, span);
        bc.cur_block = body;
        let idx_i = bc.value_local(Operand::copy_local(i), Type::U32, span);
        let ch = self.read_place_op(&bc.func, Place::local(st).index(idx_i));
        let ni = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni), span });
        let is_dot = binary(bc, Type::Bool, BinOp::Eq, ch.clone(), word(u32::from(b'.')), span);
        let dot_bb = bc.func.add_block();
        let dig_bb = bc.func.add_block();
        bc.fork(is_dot, dot_bb, dig_bb, span);

        bc.cur_block = dot_bb;
        let set_d = bc.func.add_block();
        bc.fork(Operand::copy_local(saw_dot), bad_bb, set_d, span);
        bc.cur_block = set_d;
        bc.emit(Statement::Assign { place: Place::local(saw_dot), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
        bc.jumps(head);

        bc.cur_block = dig_bb;
        let ge0 = binary(bc, Type::Bool, BinOp::Ge, ch.clone(), word(u32::from(b'0')), span);
        let le9 = binary(bc, Type::Bool, BinOp::Le, ch.clone(), word(u32::from(b'9')), span);
        let ok_d = binary(bc, Type::Bool, BinOp::And, ge0, le9, span);
        let acc_bb = bc.func.add_block();
        bc.fork(ok_d, acc_bb, bad_bb, span);
        bc.cur_block = acc_bb;
        bc.emit(Statement::Assign { place: Place::local(saw_digit), rvalue: Rvalue::Use(Operand::Const(ConstValue::Bool(true))), span });
        let d_u = binary(bc, Type::U32, BinOp::CheckedSub, ch, word(u32::from(b'0')), span);
        let d64 = emit_cast(bc, CastKind::U32ToU64, d_u, Type::U64, span);
        let dw = pack_w128(bc, sid, d64, u64_c(0), span);
        let (m10, o1) = self.w128_checked_arith(bc, "mul", Operand::copy_local(mag), ten.clone(), false, span);
        let (m1, o2) = self.w128_checked_arith(bc, "add", m10, dw, false, span);
        let ns = bc.select_operand(Type::U32, Operand::copy_local(saw_dot), span, |bc| binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(scale), word(1), span), |_| Operand::copy_local(scale));
        let s_ov = binary(bc, Type::Bool, BinOp::Gt, ns.clone(), word(MAX_SCALE), span);
        let _f9 = binary(bc, Type::Bool, BinOp::Or, o1, o2, span);
        let any_ov = binary(bc, Type::Bool, BinOp::Or, _f9, s_ov, span);
        let next_iter = bc.func.add_block();
        bc.fork(any_ov, bad_bb, next_iter, span);
        bc.cur_block = next_iter;
        bc.emit(Statement::Assign { place: Place::local(mag), rvalue: Rvalue::Use(m1), span });
        bc.emit(Statement::Assign { place: Place::local(scale), rvalue: Rvalue::Use(ns), span });
        bc.jumps(head);

        bc.cur_block = fin;
        let ok_fin = bc.func.add_block();
        bc.fork(Operand::copy_local(saw_digit), ok_fin, bad_bb, span);
        bc.cur_block = ok_fin;
        let (ml, mh) = unpack_w128(self, bc, sid, Operand::copy_local(mag), span);
        let _f10 = binary(bc, Type::U64, BinOp::BitOr, ml, mh, span);
        let is_z = binary(bc, Type::Bool, BinOp::Eq, _f10, u64_c(0), span);
        let eff_neg = bc.select_operand(Type::Bool, is_z.clone(), span, |_| Operand::Const(ConstValue::Bool(false)), |_| Operand::copy_local(neg));
        let eff_scale = bc.select_operand(Type::U32, is_z, span, |_| word(0), |_| Operand::copy_local(scale));
        let res = self.dec_finish_signed(bc, Operand::copy_local(mag), eff_neg, eff_scale, span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(res), span });
        bc.jumps(done);

        bc.cur_block = bad_bb;
        let n = opt_none(bc, eid, span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(n), span });
        bc.jumps(done);

        bc.cur_block = done;
        Operand::Copy(Place::local(out))
    }

    pub(crate) fn dec_to_string(&mut self, bc: &mut BodyCtx, a: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let (lo, hi, sc) = unpack_dec(self, bc, did, a, span);
        let m = pack_w128(bc, sid, lo, hi, span);
        let zero = self.w128_const(bc, 0, span);
        let neg = w128_lt(self, bc, sid, m.clone(), zero, true, span);
        let mag = bc.select_operand(Type::Struct(sid), neg.clone(), span, |bc| self.w128_wneg(bc, m.clone(), span), |_| m.clone());
        let raw = self.w128_to_string(bc, mag, false, span);
        let (etid, tid) = self.buffer_type(&Ty::String);
        let raw_l = bc.value_local(raw, Type::Table(etid), span);
        let dlen = bc.value(Type::U32, Rvalue::TableLen { table: Place::local(raw_l) }, span);
        let out = bc.new_temp(Type::Table(etid), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::TableNew { table_id: tid, capacity: word(44) }, span });
        let m_bb = bc.func.add_block();
        let body_bb = bc.func.add_block();
        bc.fork(neg, m_bb, body_bb, span);
        bc.cur_block = m_bb;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'-')) }, span);
        bc.jumps(body_bb);

        bc.cur_block = body_bb;
        let no_dot = binary(bc, Type::Bool, BinOp::Eq, sc.clone(), word(0), span);
        let copy_all = bc.func.add_block();
        let with_dot = bc.func.add_block();
        let drop_bb = bc.func.add_block();
        bc.fork(no_dot, copy_all, with_dot, span);

        bc.cur_block = copy_all;
        let i = bc.value_local(word(0), Type::U32, span);
        let ch = bc.func.add_block();
        let cb = bc.func.add_block();
        bc.jumps(ch);
        bc.cur_block = ch;
        let _f11 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), dlen.clone(), span);
        bc.fork(_f11, cb, drop_bb, span);
        bc.cur_block = cb;
        let c = bc.value(Type::U32, Rvalue::TableGetAt { table: Place::local(raw_l), dense_index: Operand::copy_local(i) }, span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: c }, span);
        let _f12 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f12), span });
        bc.jumps(ch);

        bc.cur_block = with_dot;
        let frac_only = binary(bc, Type::Bool, BinOp::Le, dlen.clone(), sc.clone(), span);
        let fo_bb = bc.func.add_block();
        let split_bb = bc.func.add_block();
        bc.fork(frac_only, fo_bb, split_bb, span);

        bc.cur_block = fo_bb;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'0')) }, span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'.')) }, span);
        let _f13 = binary(bc, Type::U32, BinOp::CheckedSub, sc.clone(), dlen.clone(), span);
        let pad = bc.value_local(_f13, Type::U32, span);
        let ph = bc.func.add_block();
        let pb = bc.func.add_block();
        let fc = bc.func.add_block();
        bc.jumps(ph);
        bc.cur_block = ph;
        let _f14 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(pad), word(0), span);
        bc.fork(_f14, pb, fc, span);
        bc.cur_block = pb;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'0')) }, span);
        let _f15 = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(pad), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(pad), rvalue: Rvalue::Use(_f15), span });
        bc.jumps(ph);
        bc.cur_block = fc;
        let fi = bc.value_local(word(0), Type::U32, span);
        let fch = bc.func.add_block();
        let fcb = bc.func.add_block();
        bc.jumps(fch);
        bc.cur_block = fch;
        let _f16 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(fi), dlen.clone(), span);
        bc.fork(_f16, fcb, drop_bb, span);
        bc.cur_block = fcb;
        let c = bc.value(Type::U32, Rvalue::TableGetAt { table: Place::local(raw_l), dense_index: Operand::copy_local(fi) }, span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: c }, span);
        let _f17 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(fi), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(fi), rvalue: Rvalue::Use(_f17), span });
        bc.jumps(fch);

        bc.cur_block = split_bb;
        let dot_pos = binary(bc, Type::U32, BinOp::CheckedSub, dlen.clone(), sc, span);
        let si = bc.value_local(word(0), Type::U32, span);
        let sch = bc.func.add_block();
        let scb = bc.func.add_block();
        let emit_dot = bc.func.add_block();
        let push_d = bc.func.add_block();
        bc.jumps(sch);
        bc.cur_block = sch;
        let _f18 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(si), dlen.clone(), span);
        bc.fork(_f18, scb, drop_bb, span);
        bc.cur_block = scb;
        let _f19 = binary(bc, Type::Bool, BinOp::Eq, Operand::copy_local(si), dot_pos, span);
        bc.fork(_f19, emit_dot, push_d, span);
        bc.cur_block = emit_dot;
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: word(u32::from(b'.')) }, span);
        bc.jumps(push_d);
        bc.cur_block = push_d;
        let c = bc.value(Type::U32, Rvalue::TableGetAt { table: Place::local(raw_l), dense_index: Operand::copy_local(si) }, span);
        let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(out), value: c }, span);
        let _f20 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(si), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(si), rvalue: Rvalue::Use(_f20), span });
        bc.jumps(sch);

        bc.cur_block = drop_bb;
        bc.emit(Statement::Drop { place: Place::local(raw_l), span });
        Operand::Move(Place::local(out))
    }

    pub(crate) fn lower_decimal_static(
        &mut self,
        bc: &mut BodyCtx,
        method: &str,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        let eid = self.ensure_option_enum(Type::Struct(did));
        match method {
            "from_i64" if args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let w = self.w128_from_scalar(bc, v, Type::I64, true, slime_check::ty::IntConversion::Wrapping, span);
                let (lo, hi) = unpack_w128(self, bc, sid, w, span);
                Some(pack_dec(bc, did, lo, hi, word(0), span))
            }
            "from_i128" if args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let (lo, hi) = unpack_w128(self, bc, sid, v, span);
                Some(pack_dec(bc, did, lo, hi, word(0), span))
            }
            "from_scaled" if args.len() == 2 => {
                let v = self.lower_expr(bc, &args[0].value);
                let sc = self.lower_expr(bc, &args[1].value);
                let ok = binary(bc, Type::Bool, BinOp::Le, sc.clone(), word(MAX_SCALE), span);
                Some(bc.select_operand(
                    Type::Enum(eid),
                    ok,
                    span,
                    |bc| {
                        let (lo, hi) = unpack_w128(self, bc, sid, v.clone(), span);
                        let dec = pack_dec(bc, did, lo, hi, sc.clone(), span);
                        opt_some(bc, eid, dec, span)
                    },
                    |bc| opt_none(bc, eid, span),
                ))
            }
            "from_str" if args.len() == 1 => {
                let s = self.as_view(bc, &args[0].value, false, span);
                Some(self.dec_from_str(bc, Operand::Copy(s), span))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_decimal_method(
        &mut self,
        bc: &mut BodyCtx,
        method: &str,
        recv: Operand,
        args: &[HirCallArg],
        span: MirSpan,
    ) -> Option<Operand> {
        let sid = self.ensure_wide128_struct();
        let did = self.ensure_decimal_struct();
        match method {
            "mantissa" if args.is_empty() => {
                let (lo, hi, _) = unpack_dec(self, bc, did, recv, span);
                Some(pack_w128(bc, sid, lo, hi, span))
            }
            "scale" if args.is_empty() => Some(unpack_dec(self, bc, did, recv, span).2),
            "normalize" if args.is_empty() => Some(self.dec_normalize(bc, recv, span)),
            "neg" if args.is_empty() => {
                let (lo, hi, sc) = unpack_dec(self, bc, did, recv, span);
                let m = pack_w128(bc, sid, lo, hi, span);
                let nm = self.w128_neg(bc, m, true, span);
                let (nlo, nhi) = unpack_w128(self, bc, sid, nm, span);
                Some(pack_dec(bc, did, nlo, nhi, sc, span))
            }
            "abs" if args.is_empty() => {
                let (lo, hi, sc) = unpack_dec(self, bc, did, recv, span);
                let m = pack_w128(bc, sid, lo, hi, span);
                let zero = self.w128_const(bc, 0, span);
                let is_neg = w128_lt(self, bc, sid, m.clone(), zero, true, span);
                let am = bc.select_operand(Type::Struct(sid), is_neg, span, |bc| self.w128_neg(bc, m.clone(), true, span), |_| m.clone());
                let (alo, ahi) = unpack_w128(self, bc, sid, am, span);
                Some(pack_dec(bc, did, alo, ahi, sc, span))
            }
            "to_string" if args.is_empty() => Some(self.dec_to_string(bc, recv, span)),
            "checked_add" | "checked_sub" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                Some(self.dec_add_sub(bc, recv, rhs, method == "checked_sub", span))
            }
            "checked_mul" if args.len() == 1 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                Some(self.dec_mul(bc, recv, rhs, span))
            }
            "checked_div" if args.len() == 3 => {
                let rhs = self.lower_expr(bc, &args[0].value);
                let sc = self.lower_expr(bc, &args[1].value);
                let mode = self.lower_expr(bc, &args[2].value);
                Some(self.dec_div(bc, recv, rhs, sc, mode, span))
            }
            "round_to" if args.len() == 2 => {
                let sc = self.lower_expr(bc, &args[0].value);
                let mode = self.lower_expr(bc, &args[1].value);
                Some(self.dec_round_to(bc, recv, sc, mode, span))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_decimal_binary(
        &mut self,
        bc: &mut BodyCtx,
        op: BinaryOp,
        a: Operand,
        b: Operand,
        span: MirSpan,
    ) -> Operand {
        let did = self.ensure_decimal_struct();
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let opt = match op {
                    BinaryOp::Add => self.dec_add_sub(bc, a, b, false, span),
                    BinaryOp::Sub => self.dec_add_sub(bc, a, b, true, span),
                    _ => self.dec_mul(bc, a, b, span),
                };
                let tmp = bc.new_temp(self.operand_ty(&bc.func, &opt), span);
                bc.emit(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(opt), span });
                let tag = bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
                let is_none = binary(bc, Type::Bool, BinOp::Eq, tag, word(0), span);
                trap_on_overflow(bc, is_none, span);
                let _ = did;
                self.read_place_op(&bc.func, Place::local(tmp).downcast(1).field(0))
            }
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let c = self.dec_cmp(bc, a, b, span);
                let bop = match op {
                    BinaryOp::Eq => BinOp::Eq, BinaryOp::Ne => BinOp::Ne, BinaryOp::Lt => BinOp::Lt,
                    BinaryOp::Le => BinOp::Le, BinaryOp::Gt => BinOp::Gt, _ => BinOp::Ge,
                };
                binary(bc, Type::Bool, bop, c, Operand::Const(ConstValue::I32(0)), span)
            }
            _ => self.unsupported_value(span, "use `checked_div(rhs, scale, mode)` for Decimal division"),
        }
    }
}
