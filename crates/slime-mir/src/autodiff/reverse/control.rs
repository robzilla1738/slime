//! Inline small statically scheduled scalar regions. Integer operations are
//! evaluated with the source widths and checked semantics. Floating-point
//! expressions are emitted verbatim in execution order.
use crate::ir::{BinOp, ConstValue, Function, Operand, Rvalue, Statement, Terminator};

use super::super::cfg::analyze_cfg;

pub(super) fn flatten_series(work: &mut Function) {
    // The single-loop planner already handles fixed and runtime trips.
    if work.blocks.len() < 5
        || work.blocks.len() > 32
        || !work.call_cleanup.is_empty()
        || !work.trap_cleanup.is_empty()
        || !work.ret_ty.is_float()
        || analyze_cfg(work).loops.len() < 2
    {
        return;
    }
    let Some((statements, term)) = trace(work) else {
        return;
    };
    work.blocks.clear();
    work.entry_block = work.add_block();
    let block = work.block_mut(work.entry_block);
    block.stmts = statements;
    block.set_term(term);
}

fn trace(work: &Function) -> Option<(Vec<Statement>, Terminator)> {
    // Limit both compile time and code growth independently. A cycle with
    // no proven exit cannot consume unbounded compiler time.
    const MAX_BLOCK_VISITS: usize = 64;
    const MAX_SCALAR_STATEMENTS: usize = 32;
    let mut fuel = 128usize;
    let mut known = vec![None; work.locals.len()];
    let mut current = work.entry_block;
    let mut emitted = Vec::new();
    for _ in 0..MAX_BLOCK_VISITS {
        let block = &work.blocks[current.index()];
        for stmt in &block.stmts {
            fuel = fuel.checked_sub(1)?;
            let Statement::Assign { place, rvalue, .. } = stmt else {
                return None;
            };
            if !place.is_plain_local() {
                return None;
            }
            let id = place.local.index();
            if work.locals[id].ty.is_float() {
                if emitted.len() >= MAX_SCALAR_STATEMENTS || !plain_float(work, rvalue) {
                    return None;
                }
                emitted.push(stmt.clone());
            } else {
                known[id] = Some(control(rvalue, &known)?);
            }
        }
        current = match &block.terminator {
            Terminator::Goto(next) => *next,
            Terminator::Branch {
                cond: Operand::Copy(p),
                then_block,
                else_block,
                ..
            } if p.is_plain_local() => {
                let ConstValue::Bool(taken) = known[p.local.index()].as_ref()? else {
                    return None;
                };
                if *taken {
                    *then_block
                } else {
                    *else_block
                }
            }
            Terminator::Return {
                value: Operand::Copy(p),
                ..
            } if p.is_plain_local() => {
                return Some((emitted, block.terminator.clone()));
            }
            _ => return None,
        };
    }
    None
}

fn plain_float(work: &Function, rvalue: &Rvalue) -> bool {
    let scalar = |op: &Operand| match op {
        Operand::Const(ConstValue::F32(_) | ConstValue::F64(_)) => true,
        Operand::Copy(p) => p.is_plain_local() && work.locals[p.local.index()].ty.is_float(),
        _ => false,
    };
    match rvalue {
        Rvalue::Use(operand) | Rvalue::UnaryOp { operand, .. } => scalar(operand),
        Rvalue::BinaryOp { lhs, rhs, .. } => scalar(lhs) && scalar(rhs),
        _ => false,
    }
}

fn control(rvalue: &Rvalue, known: &[Option<ConstValue>]) -> Option<ConstValue> {
    use ConstValue::{Bool, I32, U32};
    match rvalue {
        Rvalue::Use(Operand::Const(c @ (I32(_) | U32(_)))) => Some(c.clone()),
        Rvalue::BinaryOp {
            op,
            lhs: Operand::Copy(p),
            rhs: Operand::Const(rhs),
        } if p.is_plain_local() => match (op, known[p.local.index()].as_ref()?, rhs) {
            (BinOp::Lt, I32(a), I32(b)) => Some(Bool(a < b)),
            (BinOp::Lt, U32(a), U32(b)) => Some(Bool(a < b)),
            (BinOp::CheckedAdd, I32(a), I32(b)) => a.checked_add(*b).map(I32),
            (BinOp::CheckedAdd, U32(a), U32(b)) => a.checked_add(*b).map(U32),
            _ => None,
        },
        _ => None,
    }
}
