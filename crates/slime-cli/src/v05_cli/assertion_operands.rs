//! Re-evaluate a direct equality check with the original expected operand.
//! A candidate can otherwise pass by changing a helper used to compute the
//! expected value, even though the recorded test text is unchanged.
use slime_mir::{BinOp, FuncId, Function, Operand, Place, Rvalue, Span, Statement, Terminator};

fn local(value: &Operand) -> Option<&Place> {
    match value {
        Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => Some(p),
        _ => None,
    }
}

// Follow the comparison's actual MIR operands. Calls in arguments or other
// statements must not be mistaken for the call producing the compared value.
pub(super) fn subject(function: &Function, site: Span) -> Option<(FuncId, Span)> {
    let statements = || function.blocks.iter().flat_map(|block| &block.stmts);
    let condition = statements().find_map(|stmt| match stmt {
        Statement::Assert { cond, span, .. } if *span == site => local(cond),
        _ => None,
    })?;
    let (lhs, rhs) = statements().find_map(|stmt| match stmt {
        Statement::Assign {
            place,
            rvalue:
                Rvalue::BinaryOp {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                },
            ..
        } if place == condition => Some((lhs, rhs)),
        _ => None,
    })?;
    // For two computed operands the left side is the observed result.
    // Also recognize the common literal-first form.
    let actual = local(if matches!(lhs, Operand::Const(_)) {
        rhs
    } else {
        lhs
    })?;
    function
        .blocks
        .iter()
        .find_map(|block| match &block.terminator {
            Terminator::Call {
                callee: Operand::FuncRef(id),
                dst: Some(dst),
                span,
                ..
            } if dst == actual
                && span.file == site.file
                && span.start >= site.start
                && span.end <= site.end =>
            {
                Some((*id, *span))
            }
            _ => None,
        })
}
