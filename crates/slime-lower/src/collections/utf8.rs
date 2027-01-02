//! Validate in shared MIR. A str has the same representation as a read-only
//! byte slice, but must never contain partial, overlong or non-scalar values.
use super::*;

fn assign(b: &mut BodyCtx, dst: LocalId, value: Operand, span: MirSpan) {
    b.emit(Statement::Assign {
        place: Place::local(dst),
        rvalue: Rvalue::Use(value),
        span,
    });
}

fn cmp(b: &mut BodyCtx, lhs: Operand, op: BinOp, rhs: Operand, s: MirSpan) -> Operand {
    b.value(Type::Bool, Rvalue::BinaryOp { op, lhs, rhs }, s)
}

pub(super) fn validate(b: &mut BodyCtx, bytes: &Place, s: MirSpan) -> Operand {
    let len = b.value(Type::U32, Rvalue::Len(bytes.clone()), s);
    let left = b.new_temp(Type::U32, s);
    let lo = b.new_temp(Type::U32, s);
    let hi = b.new_temp(Type::U32, s);
    assign(b, left, word(0), s);
    assign(b, lo, word(0x80), s);
    assign(b, hi, word(0xbf), s);
    let invalid = b.func.add_block();
    let done = b.func.add_block();
    let valid = b.new_temp(Type::Bool, s);
    b.dense_loop(len, s, |b, i| {
        let byte = Operand::Copy(bytes.clone().index(i));
        let lead = b.func.add_block();
        let tail = b.func.add_block();
        let advance = b.func.add_block();
        let start = cmp(b, Operand::copy_local(left), BinOp::Eq, word(0), s);
        b.fork(start, lead, tail, s);

        b.cur_block = tail;
        let high = b.func.add_block();
        let accept = b.func.add_block();
        let under = cmp(b, byte.clone(), BinOp::Lt, Operand::copy_local(lo), s);
        b.fork(under, invalid, high, s);
        b.cur_block = high;
        let over = cmp(b, byte.clone(), BinOp::Gt, Operand::copy_local(hi), s);
        b.fork(over, invalid, accept, s);
        b.cur_block = accept;
        let rest = b.word_op(BinOp::CheckedSub, Operand::copy_local(left), word(1), s);
        assign(b, left, rest, s);
        assign(b, lo, word(0x80), s);
        assign(b, hi, word(0xbf), s);
        b.jumps(advance);

        b.cur_block = lead;
        let non_ascii = b.func.add_block();
        let ascii = cmp(b, byte.clone(), BinOp::Lt, word(0x80), s);
        b.fork(ascii, advance, non_ascii, s);
        b.cur_block = non_ascii;
        let multibyte = b.func.add_block();
        let bad = cmp(b, byte.clone(), BinOp::Lt, word(0xc2), s);
        b.fork(bad, invalid, multibyte, s);
        b.cur_block = multibyte;
        // Inclusive lead ceiling, trailing count and first continuation bounds.
        // E0 and F0 reject overlong forms, ED excludes UTF-16 surrogates,
        // and F4 stops at U+10FFFF. Later tails always use 80..BF.
        for (last, count, min, max) in [
            (0xdf, 1, 0x80, 0xbf),
            (0xe0, 2, 0xa0, 0xbf),
            (0xec, 2, 0x80, 0xbf),
            (0xed, 2, 0x80, 0x9f),
            (0xef, 2, 0x80, 0xbf),
            (0xf0, 3, 0x90, 0xbf),
            (0xf3, 3, 0x80, 0xbf),
            (0xf4, 3, 0x80, 0x8f),
        ] {
            let accept = b.func.add_block();
            let next = b.func.add_block();
            let within = cmp(b, byte.clone(), BinOp::Le, word(last), s);
            b.fork(within, accept, next, s);
            b.cur_block = accept;
            assign(b, left, word(count), s);
            assign(b, lo, word(min), s);
            assign(b, hi, word(max), s);
            b.jumps(advance);
            b.cur_block = next;
        }
        b.jumps(invalid);
        b.cur_block = advance;
    });
    let complete = cmp(b, Operand::copy_local(left), BinOp::Eq, word(0), s);
    assign(b, valid, complete, s);
    b.jumps(done);
    b.cur_block = invalid;
    assign(b, valid, Operand::Const(ConstValue::Bool(false)), s);
    b.jumps(done);
    b.cur_block = done;
    Operand::copy_local(valid)
}
