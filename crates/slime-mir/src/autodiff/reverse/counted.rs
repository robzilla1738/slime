//! Recognize a single linear counted loop whose frame array fits a small
//! stack allocation. All other loops use the growable tape.
use crate::ir::{
    BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Statement, Terminator,
};
use crate::types::{BlockId, LocalId, StructId, Type};

use super::super::budget::tape_bytes;
use super::super::cfg::{analyze_cfg, CfgInfo};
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

        let counted = CountedLoop::recognize(work, cfg, false)?;
        if counted.body != body || !(1..=MAX_FRAMES).contains(&counted.len) {
            return None;
        }
        let len = counted.len;
        let array = Type::Array(Box::new(Type::Struct(frame)), len);
        if tape_bytes(module, work, [&array]).ok()? > MAX_BYTES {
            return None;
        }
        let cursor = out.add_local("__ad_cursor", Type::U32, true, work.span);
        Some(Self {
            header: counted.header,
            body,
            len,
            cursor,
            induction: counted.induction,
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

struct CountedLoop {
    header: BlockId,
    body: BlockId,
    exit: BlockId,
    induction: LocalId,
    test: LocalId,
    len: u32,
}

pub(super) fn fixed_trip_count(work: &Function, cfg: &CfgInfo) -> Option<usize> {
    CountedLoop::recognize(work, cfg, true).map(|loop_info| loop_info.len as usize)
}

impl CountedLoop {
    fn recognize(work: &Function, cfg: &CfgInfo, allow_copy: bool) -> Option<Self> {
        let [lp] = cfg.loops.as_slice() else {
            return None;
        };
        let header = lp.header;
        let body = *lp.latches.first()?;
        if lp.body.len() != 2 || body == header {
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
        let (last, rest) = latch.stmts.split_last()?;
        // Lowered source may compute the increment into a temporary and
        // immediately copy it to the counter. Only use this form to choose
        // a replay window. Both operations remain in the emitted body.
        let (step, result, rest) = match last {
            Statement::Assign { place, rvalue: Rvalue::Use(Operand::Copy(tmp)), .. }
                if allow_copy && place == i && tmp.is_plain_local() && tmp != i =>
            {
                let (step, rest) = rest.split_last()?;
                (step, tmp, rest)
            }
            _ => (last, i, rest),
        };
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
        if dst != result || src != i || *by != one {
            return None;
        }

        Some(Self {
            header,
            body,
            exit: *else_block,
            induction: i.local,
            test: test.local,
            len,
        })
    }
}

/// A proven zero or one trip path needs no loop stack. Preserve all
/// executed scalar assignments in order. Only the private counter and
/// condition disappear, so a consumer of either must keep the loop.
pub(super) fn flatten_short(work: &mut Function) {
    if work.blocks.len() != 4 || !work.call_cleanup.is_empty() || !work.trap_cleanup.is_empty() {
        return;
    }
    let Some(lp) = CountedLoop::recognize(work, &analyze_cfg(work), false) else {
        return;
    };
    let exit = &work.blocks[lp.exit.index()];
    if lp.len > 1 || !matches!(exit.terminator, Terminator::Return { .. }) {
        return;
    }
    // The shape proof already established the last entry write and
    // checked latch increment. Remove those two statements only.
    let entry = &work.blocks[work.entry_block.index()].stmts;
    let body = &work.blocks[lp.body.index()].stmts;
    let mut statements = entry[..entry.len() - 1].to_vec();
    if lp.len == 1 {
        statements.extend_from_slice(&body[..body.len() - 1]);
    }
    statements.extend_from_slice(&exit.stmts);
    let mut reads = Vec::new();
    for stmt in &statements {
        let Statement::Assign { place, rvalue, .. } = stmt else {
            return;
        };
        if !place.is_plain_local()
            || !matches!(work.locals[place.local.index()].ty, Type::F32 | Type::F64)
            || !matches!(
                rvalue,
                Rvalue::Use(_) | Rvalue::UnaryOp { .. } | Rvalue::BinaryOp { .. }
            )
        {
            return;
        }
        super::analysis::record_stmt_reads(stmt, &mut reads);
    }
    super::analysis::record_term_reads(&exit.terminator, &mut reads);
    if reads.contains(&lp.induction) || reads.contains(&lp.test) {
        return;
    }
    let term = exit.terminator.clone();
    work.blocks.clear();
    work.entry_block = work.add_block();
    let block = work.block_mut(work.entry_block);
    block.stmts = statements;
    block.set_term(term);
}
