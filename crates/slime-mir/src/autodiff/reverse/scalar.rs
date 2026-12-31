//! Collapse copy-only snapshots and adjoint resets in a straight-line
//! scalar derivative. A value gets a new local at each arithmetic operation,
//! so a later overwrite cannot invalidate an earlier operand.
use crate::ir::{
    AggregateKind, BinOp, ConstValue, Function, Operand, Place, Rvalue, Statement, Terminator,
};
use crate::ops::table::{
    binop_spec, binop_type_rule, unop_spec, unop_type_rule, BinOpTypeRule, UnOpTypeRule,
};
use crate::types::Type;

use super::analysis::{record_stmt_reads, record_term_reads};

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
    let block = out.add_block();
    out.entry_block = block;
    let mut values = vec![None; f.locals.len()];
    for p in f.param_locals() {
        values[p.id.index()] = Some(Operand::copy_local(p.id));
    }
    let mut current = f.entry_block;
    // The bound also rejects cyclic control flow. Dynamic branches, indirect
    // accesses, trapping operations, and calls retain the normal emitter.
    for _ in 0..f.blocks.len() {
        let bb = &f.blocks[current.index()];
        for stmt in &bb.stmts {
            let Statement::Assign {
                place,
                rvalue,
                span,
            } = stmt
            else {
                return None;
            };
            let dst = &f.locals[place.local.index()];
            if !place.is_plain_local()
                || !(scalar(&dst.ty) || dst.ty == Type::Bool || dst.ty == f.ret_ty)
            {
                return None;
            }
            let op = |x: &Operand| resolve(&values, x);
            let expr = match rvalue {
                Rvalue::Use(x) => {
                    values[dst.id.index()] = Some(op(x)?);
                    continue;
                }
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                } => {
                    // The guard for a zero cotangent (e.g. at sqrt(0)) can
                    // be known for grad, but not for a runtime VJP seed.
                    let equal = match (op(lhs)?, op(rhs)?) {
                        (
                            Operand::Const(ConstValue::F32(a)),
                            Operand::Const(ConstValue::F32(b)),
                        ) => a == b,
                        (
                            Operand::Const(ConstValue::F64(a)),
                            Operand::Const(ConstValue::F64(b)),
                        ) => a == b,
                        _ => return None,
                    };
                    values[dst.id.index()] = Some(Operand::Const(ConstValue::Bool(equal)));
                    continue;
                }
                Rvalue::BinaryOp { op: bin, lhs, rhs }
                    if binop_type_rule(*bin) == BinOpTypeRule::MatchingFloat
                        && binop_spec(*bin).effects.is_pure() =>
                {
                    let input = |x| {
                        let value = op(x)?;
                        Some(match bin {
                            BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv => {
                                arithmetic_input(&out, value)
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
                Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands,
                } => Rvalue::Aggregate {
                    kind: AggregateKind::Tuple,
                    operands: operands.iter().map(op).collect::<Option<_>>()?,
                },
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
                    values[dst.id.index()] = Some(Operand::copy_local(prev.local));
                    continue;
                }
            }
            let fresh = out.add_local(dst.name.clone(), dst.ty.clone(), false, *span);
            out.block_mut(block).push(Statement::Assign {
                place: Place::local(fresh),
                rvalue: expr,
                span: *span,
            });
            values[dst.id.index()] = Some(Operand::copy_local(fresh));
        }
        match &bb.terminator {
            Terminator::Goto(next) => current = *next,
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let Operand::Const(ConstValue::Bool(taken)) = resolve(&values, cond)? else {
                    return None;
                };
                current = if taken { *then_block } else { *else_block };
            }
            Terminator::Return { value, span } => {
                out.block_mut(block).set_term(Terminator::Return {
                    value: resolve(&values, value)?,
                    span: *span,
                });
                discard_unused(&mut out);
                return Some(out);
            }
            _ => return None,
        }
    }
    None
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::F32 | Type::F64)
}

fn resolve(values: &[Option<Operand>], op: &Operand) -> Option<Operand> {
    match op {
        Operand::Const(_) => Some(op.clone()),
        Operand::Copy(p) if p.is_plain_local() => values[p.local.index()].clone(),
        _ => None,
    }
}

// A multiplication by +1 preserves finite bits, infinities and signed zeros.
// It canonicalizes NaNs, so bypass it only at an operation which performs
// the same canonicalization. A raw parameter or tuple field can carry any
// NaN payload. The accumulator's +0 operation must still execute.
fn arithmetic_input(out: &Function, operand: Operand) -> Operand {
    let Operand::Copy(place) = &operand else {
        return operand;
    };
    // Compaction assigns one new SSA local per statement after the params.
    let Some(index) = place.local.index().checked_sub(out.param_count) else {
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
    } = &out.blocks[out.entry_block.index()].stmts[index]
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

// This block contains only pure, non-trapping SSA definitions. Follow
// actual uses so a unit product needed elsewhere stays intact.
fn discard_unused(out: &mut Function) {
    let block = &mut out.blocks[out.entry_block.index()];
    let mut live = vec![false; out.locals.len()];
    let mut reads = Vec::new();
    record_term_reads(&block.terminator, &mut reads);
    block.stmts.reverse();
    block.stmts.retain(|stmt| {
        for local in reads.drain(..) {
            live[local.index()] = true;
        }
        let Statement::Assign { place, .. } = stmt else {
            return true;
        };
        if !live[place.local.index()] {
            return false;
        }
        record_stmt_reads(stmt, &mut reads);
        true
    });
    block.stmts.reverse();
}
