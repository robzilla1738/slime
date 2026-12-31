//! Collapse copy-only snapshots and adjoint resets in a straight-line
//! scalar derivative. A value gets a new local at each arithmetic operation,
//! so a later overwrite cannot invalidate an earlier operand.
use crate::ir::{
    AggregateKind, BinOp, Function, Operand, Place, Rvalue, Statement, Terminator, UnOp,
};
use crate::types::Type;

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
    // The bound also rejects cyclic control flow. Branches, indirect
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
            if !place.is_plain_local() || !(scalar(&dst.ty) || dst.ty == f.ret_ty) {
                return None;
            }
            let op = |x: &Operand| resolve(&values, x);
            let expr = match rvalue {
                Rvalue::Use(x) => {
                    values[dst.id.index()] = Some(op(x)?);
                    continue;
                }
                Rvalue::BinaryOp {
                    op: bin @ (BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv),
                    lhs,
                    rhs,
                } => Rvalue::BinaryOp {
                    op: *bin,
                    lhs: op(lhs)?,
                    rhs: op(rhs)?,
                },
                Rvalue::UnaryOp {
                    op: UnOp::FNeg,
                    operand,
                } => Rvalue::UnaryOp {
                    op: UnOp::FNeg,
                    operand: op(operand)?,
                },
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
            Terminator::Return { value, span } => {
                out.block_mut(block).set_term(Terminator::Return {
                    value: resolve(&values, value)?,
                    span: *span,
                });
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
