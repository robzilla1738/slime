//! Recognize a single linear counted loop whose frame array fits a small
//! stack allocation. All other loops use the growable tape.
use crate::ir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Statement, Terminator,
};
use crate::types::{BlockId, LocalId, StructId, Type};

use super::super::budget::tape_bytes;
use super::super::cfg::CfgInfo;
use super::super::derivatives::EmitCtx;

#[derive(Clone, Copy)]
pub(super) struct CountedTape {
    pub header: BlockId,
    pub body: BlockId,
    pub len: u32,
    pub cursor: LocalId,
    pub induction: LocalId,
}

impl CountedTape {
    pub fn plan(
        module: &Module,
        work: &Function,
        cfg: &CfgInfo,
        body: BlockId,
        frame: StructId,
        out: &mut Function,
    ) -> Option<Self> {
        // Bound both emitted aggregate size and target stack consumption.
        const MAX_FRAMES: u32 = 256;
        const MAX_BYTES: usize = 16 * 1024;

        let [lp] = cfg.loops.as_slice() else {
            return None;
        };
        let header = lp.header;
        if lp.body.len() != 2 || !lp.latches.contains(&body) || body == header {
            return None;
        }
        let entry = &work.blocks[work.entry_block.index()];
        let head = &work.blocks[header.index()];
        let latch = &work.blocks[body.index()];
        if !cfg.preds[entry.id.index()].is_empty()
            || cfg.preds[header.index()].len() != 2
            || cfg.preds[body.index()] != [header]
            || !matches!(entry.terminator, Terminator::Goto(t) if t == header)
            || !matches!(latch.terminator, Terminator::Goto(t) if t == header)
        {
            return None;
        }
        let [Statement::Assign {
            place: test,
            rvalue:
                Rvalue::BinaryOp {
                    op: BinOp::Lt,
                    lhs: Operand::Copy(i),
                    rhs: Operand::Const(end),
                },
            ..
        }] = head.stmts.as_slice()
        else {
            return None;
        };
        let Terminator::Branch {
            cond: Operand::Copy(cond),
            then_block,
            else_block,
            ..
        } = &head.terminator
        else {
            return None;
        };
        if cond != test
            || !test.is_plain_local()
            || !i.is_plain_local()
            || *then_block != body
            || lp.body.contains(else_block)
        {
            return None;
        }
        let (len, zero, one) = match end {
            ConstValue::I32(n) => (
                u32::try_from(*n).ok()?,
                ConstValue::I32(0),
                ConstValue::I32(1),
            ),
            ConstValue::U32(n) => (*n, ConstValue::U32(0), ConstValue::U32(1)),
            _ => return None,
        };
        if !(1..=MAX_FRAMES).contains(&len) {
            return None;
        }

        // The final entry write fixes the initial value. Only direct local
        // assignments occur in the body, so no alias, swap or call can
        // change the counter before its sole checked increment.
        let Statement::Assign {
            place,
            rvalue: Rvalue::Use(Operand::Const(start)),
            ..
        } = entry.stmts.last()?
        else {
            return None;
        };
        if place != i || *start != zero {
            return None;
        }
        let (step, rest) = latch.stmts.split_last()?;
        if !rest.iter().all(|s| {
            matches!(s, Statement::Assign { place, .. }
            if place.is_plain_local() && place.local != i.local)
        }) {
            return None;
        }
        let Statement::Assign {
            place: dst,
            rvalue:
                Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd,
                    lhs: Operand::Copy(src),
                    rhs: Operand::Const(by),
                },
            ..
        } = step
        else {
            return None;
        };
        if dst != i || src != i || *by != one {
            return None;
        }

        let array = Type::Array(Box::new(Type::Struct(frame)), len);
        if tape_bytes(module, work, [&array]).ok()? > MAX_BYTES {
            return None;
        }
        let cursor = out.add_local("__ad_cursor", Type::U32, true, work.span);
        Some(Self {
            header,
            body,
            len,
            cursor,
            induction: i.local,
        })
    }

    pub fn pop(self, ctx: &mut EmitCtx<'_>, tape: LocalId, dst: LocalId) {
        ctx.assign(
            Place::local(self.cursor),
            Rvalue::BinaryOp {
                op: BinOp::CheckedSub,
                lhs: Operand::copy_local(self.cursor),
                rhs: Operand::Const(ConstValue::U32(1)),
            },
        );
        ctx.assign(
            Place::local(dst),
            Rvalue::Use(Operand::Copy(Place::local(tape).index(self.cursor))),
        );
    }
}
