//! Collapse copy-only snapshots and adjoint resets in small acyclic
//! scalar derivatives. A value gets a new local at each arithmetic operation,
//! so a later overwrite cannot invalidate an earlier operand.
use crate::ir::{
    AggregateKind, BinOp, CastKind, ConstValue, Function, Operand, Place, Rvalue, Statement,
    Terminator,
};
use crate::ops::table::{
    binop_spec, binop_type_rule, unop_spec, unop_type_rule, BinOpTypeRule, UnOpTypeRule,
};
use crate::types::{BlockId, Type};

use super::analysis::{record_stmt_reads, record_term_reads};
mod values;
use values::{Bindings, Value};

pub(super) fn compact(f: &Function) -> Option<Function> {
    let Type::Tuple(fields) = &f.ret_ty else {
        return None;
    };
    if !fields.iter().all(scalar) || !f.param_locals().iter().all(|p| scalar(&p.ty)) {
        return None;
    }
    let mut out = f.clone();
    out.locals.truncate(f.param_count);
    out.blocks.clear();
    let mut values = Bindings::new(f.locals.len());
    for p in f.param_locals() {
        values.bind(p.id, Value::Scalar(Operand::copy_local(p.id)));
    }
    out.entry_block = compact_path(f, &mut out, values, f.entry_block)?;
    discard_unused(&mut out);
    Some(out)
}

// Follow a small number of alternatives independently. After a join the
// predecessor tag is now a literal, so the reverse switch disappears.
// Share the selector and its checks and bound duplicated suffixes.
fn compact_path(
    f: &Function,
    out: &mut Function,
    mut values: Bindings,
    mut current: BlockId,
) -> Option<BlockId> {
    const MAX_BLOCKS: usize = 7;
    const MAX_SPLIT_LOCALS: usize = 128;
    if out.blocks.len() >= MAX_BLOCKS
        || (!out.blocks.is_empty() && f.locals.len() > MAX_SPLIT_LOCALS)
    {
        return None;
    }
    let block = out.add_block();
    let first_local = out.locals.len();
    for _ in 0..f.blocks.len() {
        let bb = &f.blocks[current.index()];
        for stmt in &bb.stmts {
            compact_statement(f, out, block, first_local, &mut values, stmt)?;
        }
        let mut arm = |next| compact_path(f, out, values.clone(), next);
        let term = match &bb.terminator {
            Terminator::Goto(next) => {
                current = *next;
                continue;
            }
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                span,
            } => {
                let cond = values.scalar(cond)?;
                if let Operand::Const(ConstValue::Bool(taken)) = cond {
                    current = if taken { *then_block } else { *else_block };
                    continue;
                }
                Terminator::Branch {
                    cond,
                    then_block: arm(*then_block)?,
                    else_block: arm(*else_block)?,
                    span: *span,
                }
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                span,
            } => {
                let discr = values.scalar(discr)?;
                if let Operand::Const(ConstValue::U32(tag)) = discr {
                    current = targets
                        .iter()
                        .find(|(key, _)| *key == u64::from(tag))
                        .map_or(*otherwise, |(_, next)| *next);
                    continue;
                }
                if targets.len() >= MAX_BLOCKS {
                    return None;
                }
                Terminator::SwitchInt {
                    discr,
                    targets: targets
                        .iter()
                        .map(|(key, next)| Some((*key, arm(*next)?)))
                        .collect::<Option<_>>()?,
                    otherwise: arm(*otherwise)?,
                    span: *span,
                }
            }
            Terminator::Return { value, span } => {
                let Value::Fields(operands) = values.read(value)? else {
                    return None;
                };
                let result = out.add_local("__ad_result", f.ret_ty.clone(), false, *span);
                out.block_mut(block).push(Statement::Assign {
                    place: Place::local(result),
                    rvalue: Rvalue::Aggregate {
                        kind: AggregateKind::Tuple,
                        operands: operands.to_vec(),
                    },
                    span: *span,
                });
                Terminator::Return {
                    value: Operand::copy_local(result),
                    span: *span,
                }
            }
            _ => return None,
        };
        out.block_mut(block).set_term(term);
        return Some(block);
    }
    None
}

fn compact_statement(
    f: &Function,
    out: &mut Function,
    block: BlockId,
    first_local: usize,
    values: &mut Bindings,
    stmt: &Statement,
) -> Option<()> {
    if let Statement::Swap { a, b, .. } = stmt {
        return values.swap(a, b);
    }
    let Statement::Assign {
        place,
        rvalue,
        span,
    } = stmt
    else {
        return None;
    };
    let dst = &f.locals[place.local.index()];
    if let Rvalue::Use(x) = rvalue {
        return values.write(place, values.read(x)?);
    }
    if !place.is_plain_local() {
        return None;
    }
    let op = |x: &Operand| values.scalar(x);
    match rvalue {
        Rvalue::Aggregate {
            kind: AggregateKind::Struct(_) | AggregateKind::Tuple | AggregateKind::Array(_),
            operands,
        } => {
            let fields = operands.iter().map(op).collect::<Option<_>>()?;
            values.bind(dst.id, Value::Fields(fields));
            return Some(());
        }
        Rvalue::Borrow {
            mutable: false,
            place: source,
        } if source.is_plain_local() && scalar(&f.locals[source.local.index()].ty) => {
            values.bind(dst.id, Value::Shared(source.local));
            return Some(());
        }
        _ => {}
    }
    if !(scalar(&dst.ty) || matches!(dst.ty, Type::Bool | Type::U32)) {
        return None;
    }
    let expr = match rvalue {
        Rvalue::Cast {
            kind: kind @ (CastKind::F32ToU32Checked | CastKind::F64ToU32Checked),
            operand,
        } => Rvalue::Cast {
            kind: *kind,
            operand: op(operand)?,
        },
        Rvalue::BinaryOp { op: bin, lhs, rhs }
            if matches!(
                binop_type_rule(*bin),
                BinOpTypeRule::EqComparable | BinOpTypeRule::OrderedScalar
            ) =>
        {
            let (lhs, rhs) = (op(lhs)?, op(rhs)?);
            // The guard for a zero cotangent (e.g. at sqrt(0)) can
            // be known for grad, but not for a runtime VJP seed.
            if *bin == BinOp::Eq {
                if let Some(equal) = float_equal(&lhs, &rhs) {
                    values.bind(
                        dst.id,
                        Value::Scalar(Operand::Const(ConstValue::Bool(equal))),
                    );
                    return Some(());
                }
            }
            Rvalue::BinaryOp { op: *bin, lhs, rhs }
        }
        Rvalue::BinaryOp { op: bin, lhs, rhs }
            if binop_type_rule(*bin) == BinOpTypeRule::MatchingFloat
                && binop_spec(*bin).effects.is_pure() =>
        {
            let input = |x| {
                let value = op(x)?;
                Some(match bin {
                    BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv => {
                        arithmetic_input(out, block, first_local, value)
                    }
                    _ => value,
                })
            };
            Rvalue::BinaryOp {
                op: *bin,
                lhs: input(lhs)?,
                rhs: input(rhs)?,
            }
        }
        Rvalue::UnaryOp { op: unary, operand }
            if unop_type_rule(*unary) == UnOpTypeRule::Float
                && unop_spec(*unary).effects.is_pure() =>
        {
            Rvalue::UnaryOp {
                op: *unary,
                operand: op(operand)?,
            }
        }
        _ => return None,
    };

    // Both inputs of a product may be the same local. Only reuse an
    // identical ordered expression, never reassociate the two adds
    // or replace them with a multiply by two.
    if let Some(Statement::Assign {
        place: prev,
        rvalue: last,
        ..
    }) = out.blocks[block.index()].stmts.last()
    {
        if *last == expr {
            values.bind(dst.id, Value::Scalar(Operand::copy_local(prev.local)));
            return Some(());
        }
    }
    let fresh = out.add_local(dst.name.clone(), dst.ty.clone(), false, *span);
    out.block_mut(block).push(Statement::Assign {
        place: Place::local(fresh),
        rvalue: expr,
        span: *span,
    });
    values.bind(dst.id, Value::Scalar(Operand::copy_local(fresh)));
    Some(())
}

fn float_equal(lhs: &Operand, rhs: &Operand) -> Option<bool> {
    match (lhs, rhs) {
        (Operand::Const(ConstValue::F32(a)), Operand::Const(ConstValue::F32(b))) => Some(a == b),
        (Operand::Const(ConstValue::F64(a)), Operand::Const(ConstValue::F64(b))) => Some(a == b),
        _ => None,
    }
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::F32 | Type::F64)
}

// A multiplication by +1 preserves finite bits, infinities and signed zeros.
// It canonicalizes NaNs, so bypass it only at an operation which performs
// the same canonicalization. A raw parameter or tuple field can carry any
// NaN payload. The accumulator's +0 operation must still execute.
fn arithmetic_input(
    out: &Function,
    block: BlockId,
    first_local: usize,
    operand: Operand,
) -> Operand {
    let Operand::Copy(place) = &operand else {
        return operand;
    };
    // Compaction assigns one fresh SSA local per statement in this block.
    let Some(index) = place.local.index().checked_sub(first_local) else {
        return operand;
    };
    let Statement::Assign {
        rvalue:
            Rvalue::BinaryOp {
                op: BinOp::FMul,
                lhs,
                rhs,
            },
        ..
    } = &out.blocks[block.index()].stmts[index]
    else {
        return operand;
    };
    let unit = |x: &Operand| {
        matches!(
            x,
            Operand::Const(ConstValue::F32(1.0) | ConstValue::F64(1.0))
        )
    };
    if unit(lhs) {
        rhs.clone()
    } else if unit(rhs) {
        lhs.clone()
    } else {
        operand
    }
}

// Children are emitted after their parents. Use a single live set across
// their disjoint SSA definitions so every arm keeps its prefix dependencies.
// A checked selector can trap even if its result is dead.
fn discard_unused(out: &mut Function) {
    let mut live = vec![false; out.locals.len()];
    let mut reads = Vec::new();
    for block in out.blocks.iter_mut().rev() {
        record_term_reads(&block.terminator, &mut reads);
        for local in reads.drain(..) {
            live[local.index()] = true;
        }
        block.stmts.reverse();
        block.stmts.retain(|stmt| {
            let Statement::Assign { place, rvalue, .. } = stmt else {
                return true;
            };
            if !live[place.local.index()] && !matches!(rvalue, Rvalue::Cast { .. }) {
                return false;
            }
            record_stmt_reads(stmt, &mut reads);
            for local in reads.drain(..) {
                live[local.index()] = true;
            }
            true
        });
        block.stmts.reverse();
    }
}
