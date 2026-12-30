//! On-demand pure-MIR arbitrary-precision signed integer (`BigInt`).
//!
//! Layout: non-copy struct `__SlimeBigInt { neg: bool, limbs: Vec<u32> }` using
//! normalized little-endian base-`2^32` limbs (`limbs.is_empty() => !neg`).
//! Backing storage is a Slime-managed `Vec<u32>` dropped deterministically on
//! every backend (VM, Cranelift JIT, native LLVM, and freestanding Wasm32).
use super::wide128::{pack_w128, u64_c, unpack_w128};
use super::*;
use slime_mir::{ElemTypeId, TableId};

fn bool_c(b: bool) -> Operand {
    Operand::Const(ConstValue::Bool(b))
}

fn i32_c(n: i32) -> Operand {
    Operand::Const(ConstValue::I32(n))
}

fn value_move(bc: &mut BodyCtx, ty: Type, rvalue: Rvalue, span: MirSpan) -> Operand {
    let tmp = bc.new_temp(ty, span);
    bc.emit(Statement::Assign { place: Place::local(tmp), rvalue, span });
    Operand::Move(Place::local(tmp))
}

fn pack_bi(bc: &mut BodyCtx, bid: StructId, neg: Operand, limbs: Operand, span: MirSpan) -> Operand {
    value_move(
        bc,
        Type::Struct(bid),
        Rvalue::Aggregate { kind: AggregateKind::Struct(bid), operands: vec![neg, limbs] },
        span,
    )
}

fn vec_new(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, cap: Operand, span: MirSpan) -> LocalId {
    let l = bc.new_temp(Type::Table(etid), span);
    bc.emit(Statement::Assign {
        place: Place::local(l),
        rvalue: Rvalue::TableNew { table_id: tid, capacity: cap },
        span,
    });
    l
}

fn vec_len_p(bc: &mut BodyCtx, p: &Place, span: MirSpan) -> Operand {
    bc.value(Type::U32, Rvalue::TableLen { table: p.clone() }, span)
}
fn vec_len(bc: &mut BodyCtx, l: LocalId, span: MirSpan) -> Operand {
    vec_len_p(bc, &Place::local(l), span)
}

fn vec_get_p(bc: &mut BodyCtx, p: &Place, idx: Operand, span: MirSpan) -> Operand {
    bc.value(Type::U32, Rvalue::TableGetAt { table: p.clone(), dense_index: idx }, span)
}
fn vec_get(bc: &mut BodyCtx, l: LocalId, idx: Operand, span: MirSpan) -> Operand {
    vec_get_p(bc, &Place::local(l), idx, span)
}

fn vec_push(bc: &mut BodyCtx, tid: TableId, l: LocalId, val: Operand, span: MirSpan) {
    let _ = bc.value(Type::Handle(tid), Rvalue::TableInsert { table: Place::local(l), value: val }, span);
}

fn vec_set(bc: &mut BodyCtx, l: LocalId, idx: Operand, val: Operand, span: MirSpan) {
    bc.emit(Statement::TableSetAt { table: Place::local(l), dense_index: idx, value: val, span });
}

fn vec_trim(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, src: LocalId, span: MirSpan) -> LocalId {
    let _f1 = vec_len(bc, src, span);
    let n = bc.value_local(_f1, Type::U32, span);
    let head = bc.func.add_block();
    let chk = bc.func.add_block();
    let dec = bc.func.add_block();
    let copy_init = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f2 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(n), word(0), span);
    bc.fork(_f2, chk, copy_init, span);
    bc.cur_block = chk;
    let last_i = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(n), word(1), span);
    let top = vec_get(bc, src, last_i.clone(), span);
    let _f3 = binary(bc, Type::Bool, BinOp::Eq, top, word(0), span);
    bc.fork(_f3, dec, copy_init, span);
    bc.cur_block = dec;
    bc.emit(Statement::Assign { place: Place::local(n), rvalue: Rvalue::Use(last_i), span });
    bc.jumps(head);
    bc.cur_block = copy_init;
    let out = vec_new(bc, etid, tid, Operand::copy_local(n), span);
    let i = bc.value_local(word(0), Type::U32, span);
    let ch = bc.func.add_block();
    let cb = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(ch);
    bc.cur_block = ch;
    let _f4 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), Operand::copy_local(n), span);
    bc.fork(_f4, cb, done, span);
    bc.cur_block = cb;
    let v = vec_get(bc, src, Operand::copy_local(i), span);
    vec_push(bc, tid, out, v, span);
    let _f5 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f5), span });
    bc.jumps(ch);
    bc.cur_block = done;
    out
}

fn clone_limbs(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, src: &Place, span: MirSpan) -> LocalId {
    let n = vec_len_p(bc, src, span);
    let out = vec_new(bc, etid, tid, n.clone(), span);
    let i = bc.value_local(word(0), Type::U32, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f6 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), n.clone(), span);
    bc.fork(_f6, body, done, span);
    bc.cur_block = body;
    let v = vec_get_p(bc, src, Operand::copy_local(i), span);
    vec_push(bc, tid, out, v, span);
    let _f7 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f7), span });
    bc.jumps(head);
    bc.cur_block = done;
    out
}

fn mag_cmp(bc: &mut BodyCtx, a: &Place, b: &Place, span: MirSpan) -> Operand {
    let la = vec_len_p(bc, a, span);
    let lb = vec_len_p(bc, b, span);
    let out = bc.value_local(i32_c(0), Type::I32, span);
    let lt_len = bc.func.add_block();
    let ge_len = bc.func.add_block();
    let gt_len = bc.func.add_block();
    let eq_len = bc.func.add_block();
    let done = bc.func.add_block();
    let _f8 = binary(bc, Type::Bool, BinOp::Lt, la.clone(), lb.clone(), span);
    bc.fork(_f8, lt_len, ge_len, span);
    bc.cur_block = lt_len;
    bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(i32_c(-1)), span });
    bc.jumps(done);
    bc.cur_block = ge_len;
    let _f9 = binary(bc, Type::Bool, BinOp::Gt, la.clone(), lb, span);
    bc.fork(_f9, gt_len, eq_len, span);
    bc.cur_block = gt_len;
    bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(i32_c(1)), span });
    bc.jumps(done);
    bc.cur_block = eq_len;
    let i = bc.value_local(la, Type::U32, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let diff = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f10 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(i), word(0), span);
    bc.fork(_f10, body, done, span);
    bc.cur_block = body;
    let ni = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni.clone()), span });
    let va = vec_get_p(bc, a, ni.clone(), span);
    let vb = vec_get_p(bc, b, ni, span);
    let _f11 = binary(bc, Type::Bool, BinOp::Ne, va.clone(), vb.clone(), span);
    bc.fork(_f11, diff, head, span);
    bc.cur_block = diff;
    let va_lt_vb = binary(bc, Type::Bool, BinOp::Lt, va, vb, span);
    let c = bc.select_operand(Type::I32, va_lt_vb, span, |_| i32_c(-1), |_| i32_c(1));
    bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(c), span });
    bc.jumps(done);
    bc.cur_block = done;
    Operand::copy_local(out)
}

fn mag_add(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, a: &Place, b: &Place, span: MirSpan) -> LocalId {
    let la = vec_len_p(bc, a, span);
    let lb = vec_len_p(bc, b, span);
    let la_gt_lb = binary(bc, Type::Bool, BinOp::Gt, la.clone(), lb.clone(), span);
    let max_l = bc.select_operand(Type::U32, la_gt_lb, span, |_| la.clone(), |_| lb.clone());
    let cap = binary(bc, Type::U32, BinOp::CheckedAdd, max_l.clone(), word(1), span);
    let out = vec_new(bc, etid, tid, cap, span);
    let i = bc.value_local(word(0), Type::U32, span);
    let carry = bc.value_local(u64_c(0), Type::U64, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let tail = bc.func.add_block();
    let push_c = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f12 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), max_l.clone(), span);
    bc.fork(_f12, body, tail, span);
    bc.cur_block = body;
    let i_lt_la = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), la.clone(), span);
    let va = bc.select_operand(Type::U32, i_lt_la, span, |bc| vec_get_p(bc, a, Operand::copy_local(i), span), |_| word(0));
    let i_lt_lb = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), lb.clone(), span);
    let vb = bc.select_operand(Type::U32, i_lt_lb, span, |bc| vec_get_p(bc, b, Operand::copy_local(i), span), |_| word(0));
    let _f13 = emit_cast(bc, CastKind::U32ToU64, vb, Type::U64, span);
    let _f14 = emit_cast(bc, CastKind::U32ToU64, va, Type::U64, span);
    let sum0 = binary(bc, Type::U64, BinOp::WrapAdd, _f14, _f13, span);
    let sum = binary(bc, Type::U64, BinOp::WrapAdd, sum0, Operand::copy_local(carry), span);
    let _f15 = binary(bc, Type::U64, BinOp::BitAnd, sum.clone(), u64_c(0xffff_ffff), span);
    let lo = emit_cast(bc, CastKind::U64ToU32Checked, _f15, Type::U32, span);
    vec_push(bc, tid, out, lo, span);
    let _f16 = binary(bc, Type::U64, BinOp::Shr, sum, word(32), span);
    bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(_f16), span });
    let _f17 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f17), span });
    bc.jumps(head);
    bc.cur_block = tail;
    let _f18 = binary(bc, Type::Bool, BinOp::Ne, Operand::copy_local(carry), u64_c(0), span);
    bc.fork(_f18, push_c, done, span);
    bc.cur_block = push_c;
    let _f19 = emit_cast(bc, CastKind::U64ToU32Checked, Operand::copy_local(carry), Type::U32, span);
    vec_push(bc, tid, out, _f19, span);
    bc.jumps(done);
    bc.cur_block = done;
    out
}

/// Requires `a >= b` in magnitude.
fn mag_sub(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, a: &Place, b: &Place, span: MirSpan) -> LocalId {
    let la = vec_len_p(bc, a, span);
    let lb = vec_len_p(bc, b, span);
    let raw = vec_new(bc, etid, tid, la.clone(), span);
    let i = bc.value_local(word(0), Type::U32, span);
    let borrow = bc.value_local(u64_c(0), Type::U64, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f20 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), la.clone(), span);
    bc.fork(_f20, body, done, span);
    bc.cur_block = body;
    let _f21 = vec_get_p(bc, a, Operand::copy_local(i), span);
    let va = emit_cast(bc, CastKind::U32ToU64, _f21, Type::U64, span);
    let i_lt_lb = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), lb.clone(), span);
    let vb = bc.select_operand(Type::U64, i_lt_lb, span, |bc| {
        let g = vec_get_p(bc, b, Operand::copy_local(i), span);
        emit_cast(bc, CastKind::U32ToU64, g, Type::U64, span)
    }, |_| u64_c(0));
    let sub_val = binary(bc, Type::U64, BinOp::WrapAdd, vb, Operand::copy_local(borrow), span);
    let need_b = binary(bc, Type::Bool, BinOp::Lt, va.clone(), sub_val.clone(), span);
    let diff = binary(bc, Type::U64, BinOp::WrapSub, va, sub_val, span);
    let _f22 = binary(bc, Type::U64, BinOp::BitAnd, diff, u64_c(0xffff_ffff), span);
    let lo = emit_cast(bc, CastKind::U64ToU32Checked, _f22, Type::U32, span);
    vec_push(bc, tid, raw, lo, span);
    let nb = bc.select_operand(Type::U64, need_b, span, |_| u64_c(1), |_| u64_c(0));
    bc.emit(Statement::Assign { place: Place::local(borrow), rvalue: Rvalue::Use(nb), span });
    let _f23 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f23), span });
    bc.jumps(head);
    bc.cur_block = done;
    let trimmed = vec_trim(bc, etid, tid, raw, span);
    bc.emit(Statement::Drop { place: Place::local(raw), span });
    trimmed
}

fn mag_mul(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, a: &Place, b: &Place, span: MirSpan) -> LocalId {
    let la = vec_len_p(bc, a, span);
    let lb = vec_len_p(bc, b, span);
    let total = binary(bc, Type::U32, BinOp::CheckedAdd, la.clone(), lb.clone(), span);
    let raw = vec_new(bc, etid, tid, total.clone(), span);
    let zi = bc.value_local(word(0), Type::U32, span);
    let i = bc.value_local(word(0), Type::U32, span);
    let zh = bc.func.add_block();
    let zb = bc.func.add_block();
    let oh = bc.func.add_block();
    let ob = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(zh);
    bc.cur_block = zh;
    let _f24 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(zi), total.clone(), span);
    bc.fork(_f24, zb, oh, span);
    bc.cur_block = zb;
    vec_push(bc, tid, raw, word(0), span);
    let _f25 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(zi), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(zi), rvalue: Rvalue::Use(_f25), span });
    bc.jumps(zh);
    bc.cur_block = oh;
    let _f26 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), la.clone(), span);
    bc.fork(_f26, ob, done, span);
    bc.cur_block = ob;
    let _f27 = vec_get_p(bc, a, Operand::copy_local(i), span);
    let ai = emit_cast(bc, CastKind::U32ToU64, _f27, Type::U64, span);
    let j = bc.value_local(word(0), Type::U32, span);
    let carry = bc.value_local(u64_c(0), Type::U64, span);
    let ih = bc.func.add_block();
    let ib = bc.func.add_block();
    let itail = bc.func.add_block();
    let onext = bc.func.add_block();
    bc.jumps(ih);
    bc.cur_block = ih;
    let _f28 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(j), lb.clone(), span);
    bc.fork(_f28, ib, itail, span);
    bc.cur_block = ib;
    let _f29 = vec_get_p(bc, b, Operand::copy_local(j), span);
    let bj = emit_cast(bc, CastKind::U32ToU64, _f29, Type::U64, span);
    let k = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), Operand::copy_local(j), span);
    let _f30 = vec_get(bc, raw, k.clone(), span);
    let cur = emit_cast(bc, CastKind::U32ToU64, _f30, Type::U64, span);
    let prod = binary(bc, Type::U64, BinOp::WrapMul, ai.clone(), bj, span);
    let acc0 = binary(bc, Type::U64, BinOp::WrapAdd, prod, cur, span);
    let acc = binary(bc, Type::U64, BinOp::WrapAdd, acc0, Operand::copy_local(carry), span);
    let _f31 = binary(bc, Type::U64, BinOp::BitAnd, acc.clone(), u64_c(0xffff_ffff), span);
    let lo = emit_cast(bc, CastKind::U64ToU32Checked, _f31, Type::U32, span);
    vec_set(bc, raw, k, lo, span);
    let _f32 = binary(bc, Type::U64, BinOp::Shr, acc, word(32), span);
    bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(_f32), span });
    let _f33 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(j), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(j), rvalue: Rvalue::Use(_f33), span });
    bc.jumps(ih);
    bc.cur_block = itail;
    let kt = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), lb.clone(), span);
    let _f34 = vec_get(bc, raw, kt.clone(), span);
    let cprev = emit_cast(bc, CastKind::U32ToU64, _f34, Type::U64, span);
    let csum = binary(bc, Type::U64, BinOp::WrapAdd, cprev, Operand::copy_local(carry), span);
    let _f35 = emit_cast(bc, CastKind::U64ToU32Checked, csum, Type::U32, span);
    vec_set(bc, raw, kt, _f35, span);
    bc.jumps(onext);
    bc.cur_block = onext;
    let _f36 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f36), span });
    bc.jumps(oh);
    bc.cur_block = done;
    let trimmed = vec_trim(bc, etid, tid, raw, span);
    bc.emit(Statement::Drop { place: Place::local(raw), span });
    trimmed
}

fn mag_shl1_with_bit(bc: &mut BodyCtx, tid: TableId, r: LocalId, bit: Operand, span: MirSpan) {
    let n = vec_len(bc, r, span);
    let i = bc.value_local(word(0), Type::U32, span);
    let carry = bc.value_local(bit, Type::U32, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let tail = bc.func.add_block();
    let push_b = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f37 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), n.clone(), span);
    bc.fork(_f37, body, tail, span);
    bc.cur_block = body;
    let v = vec_get(bc, r, Operand::copy_local(i), span);
    let top = binary(bc, Type::U32, BinOp::Shr, v.clone(), word(31), span);
    let sh = binary(bc, Type::U32, BinOp::Shl, v, word(1), span);
    let nv = binary(bc, Type::U32, BinOp::BitOr, sh, Operand::copy_local(carry), span);
    vec_set(bc, r, Operand::copy_local(i), nv, span);
    bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(top), span });
    let _f38 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f38), span });
    bc.jumps(head);
    bc.cur_block = tail;
    let _f39 = binary(bc, Type::Bool, BinOp::Ne, Operand::copy_local(carry), word(0), span);
    bc.fork(_f39, push_b, done, span);
    bc.cur_block = push_b;
    vec_push(bc, tid, r, Operand::copy_local(carry), span);
    bc.jumps(done);
    bc.cur_block = done;
}

fn mag_div_rem(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, a: &Place, b: &Place, want_rem: bool, span: MirSpan) -> LocalId {
    let lb = vec_len_p(bc, b, span);
    let bz = binary(bc, Type::Bool, BinOp::Eq, lb, word(0), span);
    let fail = bc.func.add_block();
    let ok = bc.func.add_block();
    bc.fork(bz, fail, ok, span);
    bc.func.trap_cleanup.insert(fail, fail);
    bc.func.block_mut(fail).set_term(Terminator::Trap { code: TrapCode::DivideByZero, span });
    bc.cur_block = ok;

    let la = vec_len_p(bc, a, span);
    let q_raw = vec_new(bc, etid, tid, la.clone(), span);
    let zi = bc.value_local(word(0), Type::U32, span);
    let zh = bc.func.add_block();
    let zb = bc.func.add_block();
    let main_init = bc.func.add_block();
    bc.jumps(zh);
    bc.cur_block = zh;
    let _f40 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(zi), la.clone(), span);
    bc.fork(_f40, zb, main_init, span);
    bc.cur_block = zb;
    vec_push(bc, tid, q_raw, word(0), span);
    let _f41 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(zi), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(zi), rvalue: Rvalue::Use(_f41), span });
    bc.jumps(zh);

    bc.cur_block = main_init;
    let _f42 = vec_new(bc, etid, tid, word(4), span);
    let r = bc.value_local(Operand::Move(Place::local(_f42)), Type::Table(etid), span);
    let total_bits = binary(bc, Type::U32, BinOp::CheckedMul, la, word(32), span);
    let bit_idx = bc.value_local(total_bits, Type::U32, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let sub_bb = bc.func.add_block();
    let cont_bb = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f43 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(bit_idx), word(0), span);
    bc.fork(_f43, body, done, span);
    bc.cur_block = body;
    let bi = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(bit_idx), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(bit_idx), rvalue: Rvalue::Use(bi.clone()), span });
    let w_idx = binary(bc, Type::U32, BinOp::CheckedDiv, bi.clone(), word(32), span);
    let b_off = binary(bc, Type::U32, BinOp::BitAnd, bi, word(31), span);
    let a_word = vec_get_p(bc, a, w_idx.clone(), span);
    let _f44 = binary(bc, Type::U32, BinOp::Shr, a_word, b_off.clone(), span);
    let a_bit = binary(bc, Type::U32, BinOp::BitAnd, _f44, word(1), span);
    mag_shl1_with_bit(bc, tid, r, a_bit, span);
    let cmp = mag_cmp(bc, &Place::local(r), b, span);
    let _f45 = binary(bc, Type::Bool, BinOp::Ge, cmp, i32_c(0), span);
    bc.fork(_f45, sub_bb, cont_bb, span);
    bc.cur_block = sub_bb;
    let next_r = mag_sub(bc, etid, tid, &Place::local(r), b, span);
    bc.emit(Statement::Drop { place: Place::local(r), span });
    bc.emit(Statement::Assign { place: Place::local(r), rvalue: Rvalue::Use(Operand::Move(Place::local(next_r))), span });
    let qw = vec_get(bc, q_raw, w_idx.clone(), span);
    let _f46 = binary(bc, Type::U32, BinOp::Shl, word(1), b_off, span);
    let nqw = binary(bc, Type::U32, BinOp::BitOr, qw, _f46, span);
    vec_set(bc, q_raw, w_idx, nqw, span);
    bc.jumps(cont_bb);
    bc.cur_block = cont_bb;
    bc.jumps(head);
    bc.cur_block = done;
    if want_rem {
        bc.emit(Statement::Drop { place: Place::local(q_raw), span });
        r
    } else {
        bc.emit(Statement::Drop { place: Place::local(r), span });
        let q = vec_trim(bc, etid, tid, q_raw, span);
        bc.emit(Statement::Drop { place: Place::local(q_raw), span });
        q
    }
}

fn mag_div_small(bc: &mut BodyCtx, etid: ElemTypeId, tid: TableId, a: LocalId, d: u32, span: MirSpan) -> (LocalId, Operand) {
    let n = vec_len(bc, a, span);
    let raw = vec_new(bc, etid, tid, n.clone(), span);
    let zi = bc.value_local(word(0), Type::U32, span);
    let i = bc.value_local(n.clone(), Type::U32, span);
    let rem = bc.value_local(u64_c(0), Type::U64, span);
    let zh = bc.func.add_block();
    let zb = bc.func.add_block();
    let dh = bc.func.add_block();
    let db = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(zh);
    bc.cur_block = zh;
    let _f47 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(zi), n, span);
    bc.fork(_f47, zb, dh, span);
    bc.cur_block = zb;
    vec_push(bc, tid, raw, word(0), span);
    let _f48 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(zi), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(zi), rvalue: Rvalue::Use(_f48), span });
    bc.jumps(zh);
    bc.cur_block = dh;
    let _f49 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(i), word(0), span);
    bc.fork(_f49, db, done, span);
    bc.cur_block = db;
    let ni = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(ni.clone()), span });
    let _f50 = vec_get(bc, a, ni.clone(), span);
    let limb = emit_cast(bc, CastKind::U32ToU64, _f50, Type::U64, span);
    let _f51 = binary(bc, Type::U64, BinOp::Shl, Operand::copy_local(rem), word(32), span);
    let cur = binary(bc, Type::U64, BinOp::BitOr, _f51, limb, span);
    let q = binary(bc, Type::U64, BinOp::CheckedDiv, cur.clone(), u64_c(u64::from(d)), span);
    let nr = binary(bc, Type::U64, BinOp::CheckedRem, cur, u64_c(u64::from(d)), span);
    let _f52 = emit_cast(bc, CastKind::U64ToU32Checked, q, Type::U32, span);
    vec_set(bc, raw, ni, _f52, span);
    bc.emit(Statement::Assign { place: Place::local(rem), rvalue: Rvalue::Use(nr), span });
    bc.jumps(dh);
    bc.cur_block = done;
    let trimmed = vec_trim(bc, etid, tid, raw, span);
    bc.emit(Statement::Drop { place: Place::local(raw), span });
    (trimmed, emit_cast(bc, CastKind::U64ToU32Checked, Operand::copy_local(rem), Type::U32, span))
}

fn mag_mul_add_small(bc: &mut BodyCtx, tid: TableId, a: LocalId, mul: u32, add: u32, span: MirSpan) {
    let n = vec_len(bc, a, span);
    let i = bc.value_local(word(0), Type::U32, span);
    let carry = bc.value_local(u64_c(u64::from(add)), Type::U64, span);
    let head = bc.func.add_block();
    let body = bc.func.add_block();
    let tail = bc.func.add_block();
    let push_c = bc.func.add_block();
    let done = bc.func.add_block();
    bc.jumps(head);
    bc.cur_block = head;
    let _f53 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), n.clone(), span);
    bc.fork(_f53, body, tail, span);
    bc.cur_block = body;
    let _f54 = vec_get(bc, a, Operand::copy_local(i), span);
    let v = emit_cast(bc, CastKind::U32ToU64, _f54, Type::U64, span);
    let prod = binary(bc, Type::U64, BinOp::WrapMul, v, u64_c(u64::from(mul)), span);
    let sum = binary(bc, Type::U64, BinOp::WrapAdd, prod, Operand::copy_local(carry), span);
    let _f55 = binary(bc, Type::U64, BinOp::BitAnd, sum.clone(), u64_c(0xffff_ffff), span);
    let lo = emit_cast(bc, CastKind::U64ToU32Checked, _f55, Type::U32, span);
    vec_set(bc, a, Operand::copy_local(i), lo, span);
    let _f56 = binary(bc, Type::U64, BinOp::Shr, sum, word(32), span);
    bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(_f56), span });
    let _f57 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
    bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f57), span });
    bc.jumps(head);
    bc.cur_block = tail;
    let _f58 = binary(bc, Type::Bool, BinOp::Ne, Operand::copy_local(carry), u64_c(0), span);
    bc.fork(_f58, push_c, done, span);
    bc.cur_block = push_c;
    let _f59 = emit_cast(bc, CastKind::U64ToU32Checked, Operand::copy_local(carry), Type::U32, span);
    vec_push(bc, tid, a, _f59, span);
    bc.jumps(done);
    bc.cur_block = done;
}

impl MirLowerCtx<'_> {
    pub(crate) fn ensure_bigint_struct(&mut self) -> StructId {
        if let Some(s) = self.module.structs.iter().find(|s| s.name == "__SlimeBigInt") {
            return s.id;
        }
        let (etid, _) = self.buffer_for_elem(Type::U32);
        let sp = MirSpan::synthetic();
        self.module.add_struct(StructDef {
            id: StructId(0),
            name: "__SlimeBigInt".to_owned(),
            fields: vec![
                FieldDef { name: "neg".to_owned(), ty: Type::Bool, span: sp, default_value: None },
                FieldDef { name: "limbs".to_owned(), ty: Type::Table(etid), span: sp, default_value: None },
            ],
            is_copy: false,
            is_world: false,
            span: sp,
        })
    }

    fn bi_unpack_p(&self, bc: &BodyCtx, p: &Place) -> (Operand, Place) {
        let neg = self.read_place_op(&bc.func, p.clone().field(0));
        (neg, p.clone().field(1))
    }

    pub(crate) fn bi_from_u128(&mut self, bc: &mut BodyCtx, w: Operand, neg: Operand, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (lo, hi) = unpack_w128(self, bc, sid, w, span);
        let raw = vec_new(bc, etid, tid, word(4), span);
        let _f60 = binary(bc, Type::U64, BinOp::BitAnd, lo.clone(), u64_c(0xffff_ffff), span);
        let _f61 = emit_cast(bc, CastKind::U64ToU32Checked, _f60, Type::U32, span);
        vec_push(bc, tid, raw, _f61, span);
        let _f62 = binary(bc, Type::U64, BinOp::Shr, lo, word(32), span);
        let _f63 = emit_cast(bc, CastKind::U64ToU32Checked, _f62, Type::U32, span);
        vec_push(bc, tid, raw, _f63, span);
        let _f64 = binary(bc, Type::U64, BinOp::BitAnd, hi.clone(), u64_c(0xffff_ffff), span);
        let _f65 = emit_cast(bc, CastKind::U64ToU32Checked, _f64, Type::U32, span);
        vec_push(bc, tid, raw, _f65, span);
        let _f66 = binary(bc, Type::U64, BinOp::Shr, hi, word(32), span);
        let _f67 = emit_cast(bc, CastKind::U64ToU32Checked, _f66, Type::U32, span);
        vec_push(bc, tid, raw, _f67, span);
        let limbs = vec_trim(bc, etid, tid, raw, span);
        bc.emit(Statement::Drop { place: Place::local(raw), span });
        let _f68 = vec_len(bc, limbs, span);
        let is_z = binary(bc, Type::Bool, BinOp::Eq, _f68, word(0), span);
        let eff_neg = bc.select_operand(Type::Bool, is_z, span, |_| bool_c(false), |_| neg.clone());
        pack_bi(bc, bid, eff_neg, Operand::Move(Place::local(limbs)), span)
    }

    pub(crate) fn bi_from_str(&mut self, bc: &mut BodyCtx, s_op: Operand, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let eid = self.ensure_option_enum(Type::Struct(bid));
        let st = bc.value_local(s_op, text_type(), span);
        let len = bc.value(Type::U32, Rvalue::Len(Place::local(st)), span);
        let out = bc.new_temp(Type::Enum(eid), span);
        let bad_bb = bc.func.add_block();
        let start_bb = bc.func.add_block();
        let done = bc.func.add_block();
        let _f69 = binary(bc, Type::Bool, BinOp::Eq, len.clone(), word(0), span);
        bc.fork(_f69, bad_bb, start_bb, span);

        bc.cur_block = start_bb;
        let limbs = vec_new(bc, etid, tid, word(4), span);
        let idx0 = bc.value_local(word(0), Type::U32, span);
        let c0 = self.read_place_op(&bc.func, Place::local(st).index(idx0));
        let is_m = binary(bc, Type::Bool, BinOp::Eq, c0.clone(), word(u32::from(b'-')), span);
        let is_p = binary(bc, Type::Bool, BinOp::Eq, c0, word(u32::from(b'+')), span);
        let has_s = binary(bc, Type::Bool, BinOp::Or, is_m.clone(), is_p, span);
        let i_init = bc.select_operand(Type::U32, has_s, span, |_| word(1), |_| word(0));
        let i = bc.value_local(i_init, Type::U32, span);
        let saw_d = bc.value_local(bool_c(false), Type::Bool, span);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let acc_bb = bc.func.add_block();
        let bad_drop = bc.func.add_block();
        let fin = bc.func.add_block();
        let ok_fin = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let _f70 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), len.clone(), span);
        bc.fork(_f70, body, fin, span);
        bc.cur_block = body;
        let idx_i = bc.value_local(Operand::copy_local(i), Type::U32, span);
        let ch = self.read_place_op(&bc.func, Place::local(st).index(idx_i));
        let _f71 = binary(bc, Type::Bool, BinOp::Le, ch.clone(), word(u32::from(b'9')), span);
        let _f72 = binary(bc, Type::Bool, BinOp::Ge, ch.clone(), word(u32::from(b'0')), span);
        let ok_d = binary(bc, Type::Bool, BinOp::And, _f72, _f71, span);
        bc.fork(ok_d, acc_bb, bad_drop, span);
        bc.cur_block = acc_bb;
        bc.emit(Statement::Assign { place: Place::local(saw_d), rvalue: Rvalue::Use(bool_c(true)), span });
        let d = binary(bc, Type::U32, BinOp::CheckedSub, ch, word(u32::from(b'0')), span);
        let d_loc = bc.value_local(d, Type::U32, span);
        // Multiply by 10 then add digit d.
        let n_l = vec_len(bc, limbs, span);
        let j = bc.value_local(word(0), Type::U32, span);
        let _f73 = emit_cast(bc, CastKind::U32ToU64, Operand::copy_local(d_loc), Type::U64, span);
        let carry = bc.value_local(_f73, Type::U64, span);
        let mh = bc.func.add_block();
        let mb = bc.func.add_block();
        let mt = bc.func.add_block();
        let mp = bc.func.add_block();
        let mn = bc.func.add_block();
        bc.jumps(mh);
        bc.cur_block = mh;
        let _f74 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(j), n_l.clone(), span);
        bc.fork(_f74, mb, mt, span);
        bc.cur_block = mb;
        let _f75 = vec_get(bc, limbs, Operand::copy_local(j), span);
        let lv = emit_cast(bc, CastKind::U32ToU64, _f75, Type::U64, span);
        let p = binary(bc, Type::U64, BinOp::WrapMul, lv, u64_c(10), span);
        let s = binary(bc, Type::U64, BinOp::WrapAdd, p, Operand::copy_local(carry), span);
        let _f76 = binary(bc, Type::U64, BinOp::BitAnd, s.clone(), u64_c(0xffff_ffff), span);
        let _f77 = emit_cast(bc, CastKind::U64ToU32Checked, _f76, Type::U32, span);
        vec_set(bc, limbs, Operand::copy_local(j), _f77, span);
        let _f78 = binary(bc, Type::U64, BinOp::Shr, s, word(32), span);
        bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(_f78), span });
        let _f79 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(j), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(j), rvalue: Rvalue::Use(_f79), span });
        bc.jumps(mh);
        bc.cur_block = mt;
        let _f80 = binary(bc, Type::Bool, BinOp::Ne, Operand::copy_local(carry), u64_c(0), span);
        bc.fork(_f80, mp, mn, span);
        bc.cur_block = mp;
        let _f81 = emit_cast(bc, CastKind::U64ToU32Checked, Operand::copy_local(carry), Type::U32, span);
        vec_push(bc, tid, limbs, _f81, span);
        bc.jumps(mn);
        bc.cur_block = mn;
        let _f82 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f82), span });
        bc.jumps(head);

        bc.cur_block = fin;
        bc.fork(Operand::copy_local(saw_d), ok_fin, bad_drop, span);
        bc.cur_block = ok_fin;
        let _f83 = vec_len(bc, limbs, span);
        let is_z = binary(bc, Type::Bool, BinOp::Eq, _f83, word(0), span);
        let eff_n = bc.select_operand(Type::Bool, is_z, span, |_| bool_c(false), |_| is_m.clone());
        let val = pack_bi(bc, bid, eff_n, Operand::Move(Place::local(limbs)), span);
        let some = value_move(bc, Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![val] }, span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(some), span });
        bc.jumps(done);

        bc.cur_block = bad_drop;
        bc.emit(Statement::Drop { place: Place::local(limbs), span });
        bc.jumps(bad_bb);

        bc.cur_block = bad_bb;
        let none = value_move(bc, Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(none), span });
        bc.jumps(done);

        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }

    pub(crate) fn bi_to_string(&mut self, bc: &mut BodyCtx, val: Operand, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let tmp = bc.value_local(val, Type::Struct(bid), span);
        self.bi_to_string_p(bc, &Place::local(tmp), span)
    }
    pub(crate) fn bi_to_string_p(&mut self, bc: &mut BodyCtx, val_p: &Place, span: MirSpan) -> Operand {
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (s_etid, s_tid) = self.buffer_type(&Ty::String);
        let (neg, limbs) = self.bi_unpack_p(bc, val_p);
        let out = vec_new(bc, s_etid, s_tid, word(16), span);
        let _f84 = vec_len_p(bc, &limbs, span);
        let is_z = binary(bc, Type::Bool, BinOp::Eq, _f84, word(0), span);
        let z_bb = bc.func.add_block();
        let nz_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.fork(is_z, z_bb, nz_bb, span);

        bc.cur_block = z_bb;
        vec_push(bc, s_tid, out, word(u32::from(b'0')), span);
        bc.jumps(done);

        bc.cur_block = nz_bb;
        let cloned = clone_limbs(bc, etid, tid, &limbs, span);
        let cur = bc.value_local(Operand::Move(Place::local(cloned)), Type::Table(etid), span);
        let rev = vec_new(bc, s_etid, s_tid, word(32), span);
        let head = bc.func.add_block();
        let step = bc.func.add_block();
        let after = bc.func.add_block();
        let m_bb = bc.func.add_block();
        let copy_bb = bc.func.add_block();
        let ch = bc.func.add_block();
        let cb = bc.func.add_block();
        let fin = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let _f85 = vec_len(bc, cur, span);
        let _f86 = binary(bc, Type::Bool, BinOp::Gt, _f85, word(0), span);
        bc.fork(_f86, step, after, span);
        bc.cur_block = step;
        let (q, rem) = mag_div_small(bc, etid, tid, cur, 10, span);
        bc.emit(Statement::Drop { place: Place::local(cur), span });
        bc.emit(Statement::Assign { place: Place::local(cur), rvalue: Rvalue::Use(Operand::Move(Place::local(q))), span });
        let _f87 = binary(bc, Type::U32, BinOp::CheckedAdd, rem, word(u32::from(b'0')), span);
        vec_push(bc, s_tid, rev, _f87, span);
        bc.jumps(head);

        bc.cur_block = after;
        bc.emit(Statement::Drop { place: Place::local(cur), span });
        bc.fork(neg, m_bb, copy_bb, span);
        bc.cur_block = m_bb;
        vec_push(bc, s_tid, out, word(u32::from(b'-')), span);
        bc.jumps(copy_bb);

        bc.cur_block = copy_bb;
        let _f88 = vec_len(bc, rev, span);
        let ri = bc.value_local(_f88, Type::U32, span);
        bc.jumps(ch);
        bc.cur_block = ch;
        let _f89 = binary(bc, Type::Bool, BinOp::Gt, Operand::copy_local(ri), word(0), span);
        bc.fork(_f89, cb, fin, span);
        bc.cur_block = cb;
        let nri = binary(bc, Type::U32, BinOp::CheckedSub, Operand::copy_local(ri), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(ri), rvalue: Rvalue::Use(nri.clone()), span });
        let ch_v = vec_get(bc, rev, nri, span);
        vec_push(bc, s_tid, out, ch_v, span);
        bc.jumps(ch);
        bc.cur_block = fin;
        bc.emit(Statement::Drop { place: Place::local(rev), span });
        bc.jumps(done);

        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }

    pub(crate) fn bi_add_sub_p(&mut self, bc: &mut BodyCtx, a_p: &Place, b_p: &Place, is_sub: bool, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (na, la) = self.bi_unpack_p(bc, a_p);
        let (nb0, lb) = self.bi_unpack_p(bc, b_p);
        let nb = if is_sub {
            bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: nb0 }, span)
        } else {
            nb0
        };
        let same_sign = binary(bc, Type::Bool, BinOp::Eq, na.clone(), nb.clone(), span);
        let out = bc.new_temp(Type::Struct(bid), span);
        let add_bb = bc.func.add_block();
        let sub_bb = bc.func.add_block();
        let ge_bb = bc.func.add_block();
        let lt_bb = bc.func.add_block();
        let done = bc.func.add_block();
        bc.fork(same_sign, add_bb, sub_bb, span);

        bc.cur_block = add_bb;
        let sl = mag_add(bc, etid, tid, &la, &lb, span);
        let _f90 = vec_len(bc, sl, span);
        let z = binary(bc, Type::Bool, BinOp::Eq, _f90, word(0), span);
        let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| na.clone());
        let p = pack_bi(bc, bid, en, Operand::Move(Place::local(sl)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(p), span });
        bc.jumps(done);

        bc.cur_block = sub_bb;
        let c = mag_cmp(bc, &la, &lb, span);
        let _f91 = binary(bc, Type::Bool, BinOp::Ge, c, i32_c(0), span);
        bc.fork(_f91, ge_bb, lt_bb, span);

        bc.cur_block = ge_bb;
        let dl = mag_sub(bc, etid, tid, &la, &lb, span);
        let _f92 = vec_len(bc, dl, span);
        let z = binary(bc, Type::Bool, BinOp::Eq, _f92, word(0), span);
        let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| na.clone());
        let p = pack_bi(bc, bid, en, Operand::Move(Place::local(dl)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(p), span });
        bc.jumps(done);

        bc.cur_block = lt_bb;
        let dl = mag_sub(bc, etid, tid, &lb, &la, span);
        let _f93 = vec_len(bc, dl, span);
        let z = binary(bc, Type::Bool, BinOp::Eq, _f93, word(0), span);
        let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| nb.clone());
        let p = pack_bi(bc, bid, en, Operand::Move(Place::local(dl)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(p), span });
        bc.jumps(done);

        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }

    pub(crate) fn bi_cmp_p(&mut self, bc: &mut BodyCtx, a_p: &Place, b_p: &Place, span: MirSpan) -> Operand {
        let (na, la) = self.bi_unpack_p(bc, a_p);
        let (nb, lb) = self.bi_unpack_p(bc, b_p);
        let _f94 = vec_len_p(bc, &la, span);
        let za = binary(bc, Type::Bool, BinOp::Eq, _f94, word(0), span);
        let _f95 = vec_len_p(bc, &lb, span);
        let zb = binary(bc, Type::Bool, BinOp::Eq, _f95, word(0), span);
        let eff_na = bc.select_operand(Type::Bool, za, span, |_| bool_c(false), |_| na.clone());
        let eff_nb = bc.select_operand(Type::Bool, zb, span, |_| bool_c(false), |_| nb.clone());
        let diff = binary(bc, Type::Bool, BinOp::Ne, eff_na.clone(), eff_nb, span);
        bc.select_operand(
            Type::I32,
            diff,
            span,
            |bc| bc.select_operand(Type::I32, eff_na.clone(), span, |_| i32_c(-1), |_| i32_c(1)),
            |bc| {
                let c = mag_cmp(bc, &la, &lb, span);
                bc.select_operand(
                    Type::I32,
                    eff_na.clone(),
                    span,
                    |bc| bc.value(Type::I32, Rvalue::UnaryOp { op: UnOp::WrapNeg, operand: c.clone() }, span),
                    |_| c.clone(),
                )
            },
        )
    }

    /// Two's complement conversion of normalized `(neg, limbs)` to `mag` (with `neg` = false -> identity, `neg` = true -> `2^(32*words) - mag`).
    fn bi_twos_comp(&self, bc: &mut BodyCtx, (etid, tid): (ElemTypeId, TableId), neg: Operand, limbs: &Place, words: Operand, span: MirSpan) -> LocalId {
        let out = vec_new(bc, etid, tid, words.clone(), span);
        let n = vec_len_p(bc, limbs, span);
        let i = bc.value_local(word(0), Type::U32, span);
        let carry_init = bc.select_operand(Type::U64, neg.clone(), span, |_| u64_c(1), |_| u64_c(0));
        let carry = bc.value_local(carry_init, Type::U64, span);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let done = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let _f96 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), words.clone(), span);
        bc.fork(_f96, body, done, span);
        bc.cur_block = body;
        let i_lt_n = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), n.clone(), span);
        let raw = bc.select_operand(Type::U32, i_lt_n, span, |bc| vec_get_p(bc, limbs, Operand::copy_local(i), span), |_| word(0));
        let val = bc.select_operand(
            Type::U32,
            neg.clone(),
            span,
            |bc| {
                let inv = bc.value(Type::U32, Rvalue::UnaryOp { op: UnOp::BitNot, operand: raw.clone() }, span);
                let _f97 = emit_cast(bc, CastKind::U32ToU64, inv, Type::U64, span);
                let s = binary(bc, Type::U64, BinOp::WrapAdd, _f97, Operand::copy_local(carry), span);
                let _f98 = binary(bc, Type::U64, BinOp::Shr, s.clone(), word(32), span);
                bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(_f98), span });
                let lo_s = binary(bc, Type::U64, BinOp::BitAnd, s, u64_c(0xffff_ffff), span);
                emit_cast(bc, CastKind::U64ToU32Checked, lo_s, Type::U32, span)
            },
            |_| raw.clone(),
        );
        vec_push(bc, tid, out, val, span);
        let _f99 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f99), span });
        bc.jumps(head);
        bc.cur_block = done;
        out
    }

    pub(crate) fn bi_bitwise_p(&mut self, bc: &mut BodyCtx, op: &str, a_p: &Place, b_p: &Place, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (na, la) = self.bi_unpack_p(bc, a_p);
        let (nb, lb) = self.bi_unpack_p(bc, b_p);
        let len_a = vec_len_p(bc, &la, span);
        let len_b = vec_len_p(bc, &lb, span);
        let len_gt = binary(bc, Type::Bool, BinOp::Gt, len_a.clone(), len_b.clone(), span);
        let max_l = bc.select_operand(Type::U32, len_gt, span, |_| len_a.clone(), |_| len_b.clone());
        let words = binary(bc, Type::U32, BinOp::CheckedAdd, max_l, word(1), span);
        let ta = self.bi_twos_comp(bc, (etid, tid), na.clone(), &la, words.clone(), span);
        let tb = self.bi_twos_comp(bc, (etid, tid), nb.clone(), &lb, words.clone(), span);
        let bop = match op { "bitand" => BinOp::BitAnd, "bitor" => BinOp::BitOr, _ => BinOp::BitXor };
        let res_tc = vec_new(bc, etid, tid, words.clone(), span);
        let i = bc.value_local(word(0), Type::U32, span);
        let head = bc.func.add_block();
        let body = bc.func.add_block();
        let fin = bc.func.add_block();
        bc.jumps(head);
        bc.cur_block = head;
        let _f100 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), words.clone(), span);
        bc.fork(_f100, body, fin, span);
        bc.cur_block = body;
        let _f101 = vec_get(bc, tb, Operand::copy_local(i), span);
        let _f102 = vec_get(bc, ta, Operand::copy_local(i), span);
        let v = binary(bc, Type::U32, bop, _f102, _f101, span);
        vec_push(bc, tid, res_tc, v, span);
        let _f103 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f103), span });
        bc.jumps(head);
        bc.cur_block = fin;
        bc.emit(Statement::Drop { place: Place::local(ta), span });
        bc.emit(Statement::Drop { place: Place::local(tb), span });
        let sign_bit = match op {
            "bitand" => binary(bc, Type::Bool, BinOp::And, na, nb, span),
            "bitor" => binary(bc, Type::Bool, BinOp::Or, na, nb, span),
            _ => binary(bc, Type::Bool, BinOp::Ne, na, nb, span),
        };
        let raw_mag = self.bi_twos_comp(bc, (etid, tid), sign_bit.clone(), &Place::local(res_tc), words, span);
        bc.emit(Statement::Drop { place: Place::local(res_tc), span });
        let limbs = vec_trim(bc, etid, tid, raw_mag, span);
        bc.emit(Statement::Drop { place: Place::local(raw_mag), span });
        let _f104 = vec_len(bc, limbs, span);
        let is_z = binary(bc, Type::Bool, BinOp::Eq, _f104, word(0), span);
        let eff_n = bc.select_operand(Type::Bool, is_z, span, |_| bool_c(false), |_| sign_bit.clone());
        pack_bi(bc, bid, eff_n, Operand::Move(Place::local(limbs)), span)
    }

    pub(crate) fn bi_shl_p(&mut self, bc: &mut BodyCtx, a_p: &Place, k: Operand, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (neg, la) = self.bi_unpack_p(bc, a_p);
        let n = vec_len_p(bc, &la, span);
        let z_bb = bc.func.add_block();
        let nz_bb = bc.func.add_block();
        let done = bc.func.add_block();
        let out = bc.new_temp(Type::Struct(bid), span);
        let _f105 = binary(bc, Type::Bool, BinOp::Eq, n.clone(), word(0), span);
        bc.fork(_f105, z_bb, nz_bb, span);
        bc.cur_block = z_bb;
        let empty = vec_new(bc, etid, tid, word(0), span);
        let zp = pack_bi(bc, bid, bool_c(false), Operand::Move(Place::local(empty)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(zp), span });
        bc.jumps(done);

        bc.cur_block = nz_bb;
        let wshift = binary(bc, Type::U32, BinOp::CheckedDiv, k.clone(), word(32), span);
        let bshift = binary(bc, Type::U32, BinOp::BitAnd, k, word(31), span);
        let _f106 = binary(bc, Type::U32, BinOp::CheckedAdd, n.clone(), wshift.clone(), span);
        let _f107 = binary(bc, Type::U32, BinOp::CheckedAdd, _f106, word(1), span);
        let raw = vec_new(bc, etid, tid, _f107, span);
        let zi = bc.value_local(word(0), Type::U32, span);
        let zh = bc.func.add_block();
        let zb = bc.func.add_block();
        let ch = bc.func.add_block();
        let cb = bc.func.add_block();
        let ct = bc.func.add_block();
        let cp = bc.func.add_block();
        let fin = bc.func.add_block();
        bc.jumps(zh);
        bc.cur_block = zh;
        let _f108 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(zi), wshift, span);
        bc.fork(_f108, zb, ch, span);
        bc.cur_block = zb;
        vec_push(bc, tid, raw, word(0), span);
        let _f109 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(zi), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(zi), rvalue: Rvalue::Use(_f109), span });
        bc.jumps(zh);
        bc.cur_block = ch;
        let i = bc.value_local(word(0), Type::U32, span);
        let carry = bc.value_local(word(0), Type::U32, span);
        let inv = binary(bc, Type::U32, BinOp::CheckedSub, word(32), bshift.clone(), span);
        let ch2 = bc.func.add_block();
        bc.jumps(ch2);
        bc.cur_block = ch2;
        let _f110 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), n.clone(), span);
        bc.fork(_f110, cb, ct, span);
        bc.cur_block = cb;
        let v = vec_get_p(bc, &la, Operand::copy_local(i), span);
        let sh = binary(bc, Type::U32, BinOp::Shl, v.clone(), bshift.clone(), span);
        let nv = binary(bc, Type::U32, BinOp::BitOr, sh, Operand::copy_local(carry), span);
        let bs_zero = binary(bc, Type::Bool, BinOp::Eq, bshift.clone(), word(0), span);
        let next_c = bc.select_operand(Type::U32, bs_zero, span, |_| word(0), |bc| binary(bc, Type::U32, BinOp::Shr, v.clone(), inv.clone(), span));
        vec_push(bc, tid, raw, nv, span);
        bc.emit(Statement::Assign { place: Place::local(carry), rvalue: Rvalue::Use(next_c), span });
        let _f111 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f111), span });
        bc.jumps(ch2);
        bc.cur_block = ct;
        let _f112 = binary(bc, Type::Bool, BinOp::Ne, Operand::copy_local(carry), word(0), span);
        bc.fork(_f112, cp, fin, span);
        bc.cur_block = cp;
        vec_push(bc, tid, raw, Operand::copy_local(carry), span);
        bc.jumps(fin);
        bc.cur_block = fin;
        let trimmed = vec_trim(bc, etid, tid, raw, span);
        bc.emit(Statement::Drop { place: Place::local(raw), span });
        let p = pack_bi(bc, bid, neg, Operand::Move(Place::local(trimmed)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(p), span });
        bc.jumps(done);
        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }

    pub(crate) fn bi_shr_p(&mut self, bc: &mut BodyCtx, a_p: &Place, k: Operand, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        let (neg, la) = self.bi_unpack_p(bc, a_p);
        let n = vec_len_p(bc, &la, span);
        let wshift = binary(bc, Type::U32, BinOp::CheckedDiv, k.clone(), word(32), span);
        let bshift = binary(bc, Type::U32, BinOp::BitAnd, k, word(31), span);
        let out = bc.new_temp(Type::Struct(bid), span);
        let under = bc.func.add_block();
        let shift_bb = bc.func.add_block();
        let done = bc.func.add_block();
        let _f113 = binary(bc, Type::Bool, BinOp::Ge, wshift.clone(), n.clone(), span);
        bc.fork(_f113, under, shift_bb, span);

        bc.cur_block = under;
        let ul = vec_new(bc, etid, tid, word(1), span);
        let _f114 = binary(bc, Type::Bool, BinOp::Gt, n.clone(), word(0), span);
        let u_neg = binary(bc, Type::Bool, BinOp::And, neg.clone(), _f114, span);
        let u1 = bc.func.add_block();
        let u2 = bc.func.add_block();
        bc.fork(u_neg.clone(), u1, u2, span);
        bc.cur_block = u1;
        vec_push(bc, tid, ul, word(1), span);
        bc.jumps(u2);
        bc.cur_block = u2;
        let up = pack_bi(bc, bid, u_neg, Operand::Move(Place::local(ul)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(up), span });
        bc.jumps(done);

        bc.cur_block = shift_bb;
        let lost_nz = bc.value_local(bool_c(false), Type::Bool, span);
        let li = bc.value_local(word(0), Type::U32, span);
        let lh = bc.func.add_block();
        let lb = bc.func.add_block();
        let build = bc.func.add_block();
        bc.jumps(lh);
        bc.cur_block = lh;
        let _f115 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(li), wshift.clone(), span);
        bc.fork(_f115, lb, build, span);
        bc.cur_block = lb;
        let lv = vec_get_p(bc, &la, Operand::copy_local(li), span);
        let _f116 = binary(bc, Type::Bool, BinOp::Ne, lv, word(0), span);
        let _f117 = binary(bc, Type::Bool, BinOp::Or, Operand::copy_local(lost_nz), _f116, span);
        bc.emit(Statement::Assign { place: Place::local(lost_nz), rvalue: Rvalue::Use(_f117), span });
        let _f118 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(li), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(li), rvalue: Rvalue::Use(_f118), span });
        bc.jumps(lh);

        bc.cur_block = build;
        let rem_len = binary(bc, Type::U32, BinOp::CheckedSub, n.clone(), wshift.clone(), span);
        let raw = vec_new(bc, etid, tid, rem_len.clone(), span);
        let inv = binary(bc, Type::U32, BinOp::CheckedSub, word(32), bshift.clone(), span);
        let first_lo = vec_get_p(bc, &la, wshift.clone(), span);
        let bs_zero = binary(bc, Type::Bool, BinOp::Eq, bshift.clone(), word(0), span);
        let mask_low = bc.select_operand(Type::U32, bs_zero, span, |_| word(0), |bc| {
            let p = binary(bc, Type::U32, BinOp::Shl, word(1), bshift.clone(), span);
            binary(bc, Type::U32, BinOp::WrapSub, p, word(1), span)
        });
        let _f119 = binary(bc, Type::U32, BinOp::BitAnd, first_lo, mask_low, span);
        let low_dropped = binary(bc, Type::Bool, BinOp::Ne, _f119, word(0), span);
        let _f120 = binary(bc, Type::Bool, BinOp::Or, Operand::copy_local(lost_nz), low_dropped, span);
        bc.emit(Statement::Assign { place: Place::local(lost_nz), rvalue: Rvalue::Use(_f120), span });
        let i = bc.value_local(word(0), Type::U32, span);
        let bh = bc.func.add_block();
        let bb = bc.func.add_block();
        let after = bc.func.add_block();
        bc.jumps(bh);
        bc.cur_block = bh;
        let _f121 = binary(bc, Type::Bool, BinOp::Lt, Operand::copy_local(i), rem_len.clone(), span);
        bc.fork(_f121, bb, after, span);
        bc.cur_block = bb;
        let idx = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), wshift.clone(), span);
        let _f122 = vec_get_p(bc, &la, idx.clone(), span);
        let lo = binary(bc, Type::U32, BinOp::Shr, _f122, bshift.clone(), span);
        let idx1 = binary(bc, Type::U32, BinOp::CheckedAdd, idx, word(1), span);
        let bs_nz = binary(bc, Type::Bool, BinOp::Ne, bshift.clone(), word(0), span);
        let i1_lt = binary(bc, Type::Bool, BinOp::Lt, idx1.clone(), n.clone(), span);
        let want_hi = binary(bc, Type::Bool, BinOp::And, bs_nz, i1_lt, span);
        let hi = bc.select_operand(
            Type::U32,
            want_hi,
            span,
            |bc| {
                let w = vec_get_p(bc, &la, idx1.clone(), span);
                binary(bc, Type::U32, BinOp::Shl, w, inv.clone(), span)
            },
            |_| word(0),
        );
        let _f123 = binary(bc, Type::U32, BinOp::BitOr, lo, hi, span);
        vec_push(bc, tid, raw, _f123, span);
        let _f124 = binary(bc, Type::U32, BinOp::CheckedAdd, Operand::copy_local(i), word(1), span);
        bc.emit(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(_f124), span });
        bc.jumps(bh);

        bc.cur_block = after;
        let need_inc = binary(bc, Type::Bool, BinOp::And, neg.clone(), Operand::copy_local(lost_nz), span);
        let inc_bb = bc.func.add_block();
        let fin_bb = bc.func.add_block();
        bc.fork(need_inc, inc_bb, fin_bb, span);
        bc.cur_block = inc_bb;
        mag_mul_add_small(bc, tid, raw, 1, 1, span);
        bc.jumps(fin_bb);
        bc.cur_block = fin_bb;
        let trimmed = vec_trim(bc, etid, tid, raw, span);
        bc.emit(Statement::Drop { place: Place::local(raw), span });
        let _f125 = vec_len(bc, trimmed, span);
        let z = binary(bc, Type::Bool, BinOp::Eq, _f125, word(0), span);
        let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| neg.clone());
        let p = pack_bi(bc, bid, en, Operand::Move(Place::local(trimmed)), span);
        bc.emit(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(p), span });
        bc.jumps(done);
        bc.cur_block = done;
        Operand::Move(Place::local(out))
    }

    pub(crate) fn bi_to_u128_opt(&mut self, bc: &mut BodyCtx, val: Operand, signed: bool, span: MirSpan) -> Operand {
        let bid = self.ensure_bigint_struct();
        let tmp = bc.value_local(val, Type::Struct(bid), span);
        self.bi_to_u128_opt_p(bc, &Place::local(tmp), signed, span)
    }
    pub(crate) fn bi_to_u128_opt_p(&mut self, bc: &mut BodyCtx, val_p: &Place, signed: bool, span: MirSpan) -> Operand {
        let sid = self.ensure_wide128_struct();
        let eid = self.ensure_option_enum(Type::Struct(sid));
        let (neg, la) = self.bi_unpack_p(bc, val_p);
        let n = vec_len_p(bc, &la, span);
        let too_big = binary(bc, Type::Bool, BinOp::Gt, n.clone(), word(4), span);
        let bad_neg = if signed { bool_c(false) } else { neg.clone() };
        let bad = binary(bc, Type::Bool, BinOp::Or, too_big, bad_neg, span);
        bc.select_operand(
            Type::Enum(eid),
            bad,
            span,
            |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
            |bc| {
                let mut ws = Vec::with_capacity(4);
                for k in 0u32..4 {
                    let k_lt = binary(bc, Type::Bool, BinOp::Lt, word(k), n.clone(), span);
                    ws.push(bc.select_operand(
                        Type::U64,
                        k_lt,
                        span,
                        |bc| {
                            let w = vec_get_p(bc, &la, word(k), span);
                            emit_cast(bc, CastKind::U32ToU64, w, Type::U64, span)
                        },
                        |_| u64_c(0),
                    ));
                }
                let _f126 = binary(bc, Type::U64, BinOp::Shl, ws[1].clone(), word(32), span);
                let lo = binary(bc, Type::U64, BinOp::BitOr, ws[0].clone(), _f126, span);
                let _f127 = binary(bc, Type::U64, BinOp::Shl, ws[3].clone(), word(32), span);
                let hi = binary(bc, Type::U64, BinOp::BitOr, ws[2].clone(), _f127, span);
                let mag = pack_w128(bc, sid, lo, hi, span);
                if !signed {
                    return bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![mag] }, span);
                }
                let lim_n = self.w128_const(bc, (i128::MAX as u128) + 1, span);
                let lim_p = self.w128_const(bc, i128::MAX as u128, span);
                let limit = bc.select_operand(Type::Struct(sid), neg.clone(), span, |_| lim_n.clone(), |_| lim_p.clone());
                let ov = super::wide128::w128_lt(self, bc, sid, limit, mag.clone(), false, span);
                bc.select_operand(
                    Type::Enum(eid),
                    ov,
                    span,
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
                    |bc| {
                        let out = bc.select_operand(Type::Struct(sid), neg.clone(), span, |bc| self.w128_wneg(bc, mag.clone(), span), |_| mag.clone());
                        bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![out] }, span)
                    },
                )
            },
        )
    }

    pub(crate) fn lower_bigint_static(&mut self, bc: &mut BodyCtx, method: &str, args: &[HirCallArg], span: MirSpan) -> Option<Operand> {
        match method {
            "from_i64" if args.len() == 1 => {
                let v = self.lower_expr(bc, &args[0].value);
                let neg = binary(bc, Type::Bool, BinOp::Lt, v.clone(), Operand::Const(ConstValue::I64(0)), span);
                let w = self.w128_from_scalar(bc, v, Type::I64, true, slime_check::ty::IntConversion::Wrapping, span);
                let mag = bc.select_operand(self.operand_ty(&bc.func, &w), neg.clone(), span, |bc| self.w128_wneg(bc, w.clone(), span), |_| w.clone());
                Some(self.bi_from_u128(bc, mag, neg, span))
            }
            "from_i128" if args.len() == 1 => {
                let w = self.lower_expr(bc, &args[0].value);
                let zero = self.w128_const(bc, 0, span);
                let sid = self.ensure_wide128_struct();
                let neg = super::wide128::w128_lt(self, bc, sid, w.clone(), zero, true, span);
                let mag = bc.select_operand(Type::Struct(sid), neg.clone(), span, |bc| self.w128_wneg(bc, w.clone(), span), |_| w.clone());
                Some(self.bi_from_u128(bc, mag, neg, span))
            }
            "from_u128" if args.len() == 1 => {
                let w = self.lower_expr(bc, &args[0].value);
                Some(self.bi_from_u128(bc, w, bool_c(false), span))
            }
            "from_str" if args.len() == 1 => {
                let s = self.as_view(bc, &args[0].value, false, span);
                Some(self.bi_from_str(bc, Operand::Copy(s), span))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_bigint_method_p(&mut self, bc: &mut BodyCtx, method: &str, recv_p: &Place, args: &[HirCallArg], span: MirSpan) -> Option<Operand> {
        let bid = self.ensure_bigint_struct();
        let (etid, tid) = self.buffer_for_elem(Type::U32);
        match method {
            "clone" if args.is_empty() => {
                let (neg, la) = self.bi_unpack_p(bc, recv_p);
                let cp = clone_limbs(bc, etid, tid, &la, span);
                Some(pack_bi(bc, bid, neg, Operand::Move(Place::local(cp)), span))
            }
            "neg" if args.is_empty() => {
                let (neg, la) = self.bi_unpack_p(bc, recv_p);
                let cp = clone_limbs(bc, etid, tid, &la, span);
                let _f128 = vec_len(bc, cp, span);
                let z = binary(bc, Type::Bool, BinOp::Eq, _f128, word(0), span);
                let nn = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |bc| bc.value(Type::Bool, Rvalue::UnaryOp { op: UnOp::Not, operand: neg.clone() }, span));
                Some(pack_bi(bc, bid, nn, Operand::Move(Place::local(cp)), span))
            }
            "abs" if args.is_empty() => {
                let (_, la) = self.bi_unpack_p(bc, recv_p);
                let cp = clone_limbs(bc, etid, tid, &la, span);
                Some(pack_bi(bc, bid, bool_c(false), Operand::Move(Place::local(cp)), span))
            }
            "to_string" if args.is_empty() => Some(self.bi_to_string_p(bc, recv_p, span)),
            "to_i64" if args.is_empty() => {
                let sid = self.ensure_wide128_struct();
                let eid = self.ensure_option_enum(Type::I64);
                let opt = self.bi_to_u128_opt_p(bc, recv_p, true, span);
                let opt_ty = self.operand_ty(&bc.func, &opt);
                let tmp = bc.value_local(opt, opt_ty, span);
                let _f129 = bc.value(Type::U32, Rvalue::EnumTag(Place::local(tmp)), span);
                let ok = binary(bc, Type::Bool, BinOp::Eq, _f129, word(1), span);
                Some(bc.select_operand(
                    Type::Enum(eid),
                    ok,
                    span,
                    |bc| {
                        let w = self.read_place_op(&bc.func, Place::local(tmp).downcast(1).field(0));
                        let lo_lim = self.w128_const(bc, i64::MIN as i128 as u128, span);
                        let hi_lim = self.w128_const(bc, i64::MAX as u128, span);
                        let too_lo = super::wide128::w128_lt(self, bc, sid, w.clone(), lo_lim, true, span);
                        let too_hi = super::wide128::w128_lt(self, bc, sid, hi_lim, w.clone(), true, span);
                        let bad = binary(bc, Type::Bool, BinOp::Or, too_lo, too_hi, span);
                        bc.select_operand(
                            Type::Enum(eid),
                            bad,
                            span,
                            |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
                            |bc| {
                                let (lo, _) = unpack_w128(self, bc, sid, w.clone(), span);
                                let v = emit_cast(bc, CastKind::U64ToI64Wrap, lo, Type::I64, span);
                                bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![v] }, span)
                            },
                        )
                    },
                    |bc| bc.value(Type::Enum(eid), Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 0 }, operands: vec![] }, span),
                ))
            }
            "to_i128" if args.is_empty() => Some(self.bi_to_u128_opt_p(bc, recv_p, true, span)),
            "to_u128" if args.is_empty() => Some(self.bi_to_u128_opt_p(bc, recv_p, false, span)),
            "add" | "sub" if args.len() == 1 => {
                let rhs_p = self.materialize_place(bc, &args[0].value, false, span);
                Some(self.bi_add_sub_p(bc, recv_p, &rhs_p, method == "sub", span))
            }
            "mul" if args.len() == 1 => {
                let rhs_p = self.materialize_place(bc, &args[0].value, false, span);
                let (na, la) = self.bi_unpack_p(bc, recv_p);
                let (nb, lb) = self.bi_unpack_p(bc, &rhs_p);
                let pl = mag_mul(bc, etid, tid, &la, &lb, span);
                let _f130 = vec_len(bc, pl, span);
                let z = binary(bc, Type::Bool, BinOp::Eq, _f130, word(0), span);
                let sn = binary(bc, Type::Bool, BinOp::Ne, na, nb, span);
                let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| sn.clone());
                Some(pack_bi(bc, bid, en, Operand::Move(Place::local(pl)), span))
            }
            "div" | "rem" if args.len() == 1 => {
                let rhs_p = self.materialize_place(bc, &args[0].value, false, span);
                let want_rem = method == "rem";
                let (na, la) = self.bi_unpack_p(bc, recv_p);
                let (nb, lb) = self.bi_unpack_p(bc, &rhs_p);
                let ql = mag_div_rem(bc, etid, tid, &la, &lb, want_rem, span);
                let _f131 = vec_len(bc, ql, span);
                let z = binary(bc, Type::Bool, BinOp::Eq, _f131, word(0), span);
                let sn = if want_rem { na } else { binary(bc, Type::Bool, BinOp::Ne, na, nb, span) };
                let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| sn.clone());
                Some(pack_bi(bc, bid, en, Operand::Move(Place::local(ql)), span))
            }
            "bitand" | "bitor" | "bitxor" if args.len() == 1 => {
                let rhs_p = self.materialize_place(bc, &args[0].value, false, span);
                Some(self.bi_bitwise_p(bc, method, recv_p, &rhs_p, span))
            }
            "shl" if args.len() == 1 => {
                let k = self.lower_expr(bc, &args[0].value);
                Some(self.bi_shl_p(bc, recv_p, k, span))
            }
            "shr" if args.len() == 1 => {
                let k = self.lower_expr(bc, &args[0].value);
                Some(self.bi_shr_p(bc, recv_p, k, span))
            }
            _ => None,
        }
    }

    pub(crate) fn lower_bigint_binary_p(&mut self, bc: &mut BodyCtx, op: BinaryOp, a_p: &Place, b_p: &Place, span: MirSpan) -> Operand {
        match op {
            BinaryOp::Add | BinaryOp::Sub => self.bi_add_sub_p(bc, a_p, b_p, op == BinaryOp::Sub, span),
            BinaryOp::Mul => {
                let bid = self.ensure_bigint_struct();
                let (etid, tid) = self.buffer_for_elem(Type::U32);
                let (na, la) = self.bi_unpack_p(bc, a_p);
                let (nb, lb) = self.bi_unpack_p(bc, b_p);
                let pl = mag_mul(bc, etid, tid, &la, &lb, span);
                let _f132 = vec_len(bc, pl, span);
                let z = binary(bc, Type::Bool, BinOp::Eq, _f132, word(0), span);
                let sn = binary(bc, Type::Bool, BinOp::Ne, na, nb, span);
                let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| sn.clone());
                pack_bi(bc, bid, en, Operand::Move(Place::local(pl)), span)
            }
            BinaryOp::Div | BinaryOp::Rem => {
                let bid = self.ensure_bigint_struct();
                let (etid, tid) = self.buffer_for_elem(Type::U32);
                let want_rem = op == BinaryOp::Rem;
                let (na, la) = self.bi_unpack_p(bc, a_p);
                let (nb, lb) = self.bi_unpack_p(bc, b_p);
                let ql = mag_div_rem(bc, etid, tid, &la, &lb, want_rem, span);
                let _f133 = vec_len(bc, ql, span);
                let z = binary(bc, Type::Bool, BinOp::Eq, _f133, word(0), span);
                let sn = if want_rem { na } else { binary(bc, Type::Bool, BinOp::Ne, na, nb, span) };
                let en = bc.select_operand(Type::Bool, z, span, |_| bool_c(false), |_| sn.clone());
                pack_bi(bc, bid, en, Operand::Move(Place::local(ql)), span)
            }
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                let name = match op { BinaryOp::BitAnd => "bitand", BinaryOp::BitOr => "bitor", _ => "bitxor" };
                self.bi_bitwise_p(bc, name, a_p, b_p, span)
            }
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let c = self.bi_cmp_p(bc, a_p, b_p, span);
                let bop = match op {
                    BinaryOp::Eq => BinOp::Eq, BinaryOp::Ne => BinOp::Ne, BinaryOp::Lt => BinOp::Lt,
                    BinaryOp::Le => BinOp::Le, BinaryOp::Gt => BinOp::Gt, _ => BinOp::Ge,
                };
                binary(bc, Type::Bool, bop, c, i32_c(0), span)
            }
            _ => self.unsupported_value(span, "unsupported operator on BigInt"),
        }
    }
}
