//! Pass 6: Sound SLP-style straight-line `f32` vectorization.
//!
//! Packs adjacent independent `f32` scalar arithmetic operations (`FAdd`, `FSub`,
//! `FMul`, `FDiv`) targeting plain unborrowed locals into exact lane-wise
//! `Vec2` / `Vec3` / `Vec4` MIR operations (`VecAdd` / `VecSub` / `VecMul` /
//! `VecDiv`). Zero reassociation, zero FMA contraction, zero signed-zero or NaN
//! semantic change. Disabled in `Size` mode and restricted to hot functions in
//! `ProfileGuided` mode.

use std::collections::BTreeSet;

use crate::ir::{
    AggregateKind, BinOp, Function, LocalDecl, Module, Operand, Place, Rvalue, Statement,
};
use crate::opt::OptMode;
use crate::span::Span;
use crate::types::{LocalId, Type};

fn vec_op_for(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::FAdd => Some(BinOp::VecAdd),
        BinOp::FSub => Some(BinOp::VecSub),
        BinOp::FMul => Some(BinOp::VecMul),
        BinOp::FDiv => Some(BinOp::VecDiv),
        _ => None,
    }
}

fn vec_type_and_kind(lanes: usize) -> Option<(Type, AggregateKind)> {
    match lanes {
        4 => Some((Type::Vec4, AggregateKind::Vec4)),
        3 => Some((Type::Vec3, AggregateKind::Vec3)),
        2 => Some((Type::Vec2, AggregateKind::Vec2)),
        _ => None,
    }
}

fn op_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    }
}

fn is_plain_f32_op(f: &Function, op: &Operand) -> bool {
    match op {
        Operand::Const(crate::ir::ConstValue::F32(_)) => true,
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
            f.locals.get(p.local.index()).is_some_and(|l| l.ty == Type::F32)
        }
        _ => false,
    }
}

#[derive(Clone)]
struct LaneCandidate {
    dst: LocalId,
    op: BinOp,
    lhs: Operand,
    rhs: Operand,
    span: Span,
}

fn as_candidate(f: &Function, borrowed: &BTreeSet<LocalId>, stmt: &Statement) -> Option<LaneCandidate> {
    let Statement::Assign {
        place,
        rvalue: Rvalue::BinaryOp { op, lhs, rhs },
        span,
    } = stmt
    else {
        return None;
    };
    if !place.is_plain_local()
        || borrowed.contains(&place.local)
        || f.locals.get(place.local.index()).is_none_or(|l| l.ty != Type::F32)
    {
        return None;
    }
    vec_op_for(*op)?;
    if !is_plain_f32_op(f, lhs) || !is_plain_f32_op(f, rhs) {
        return None;
    }
    if op_local(lhs).is_some_and(|l| borrowed.contains(&l))
        || op_local(rhs).is_some_and(|l| borrowed.contains(&l))
    {
        return None;
    }
    Some(LaneCandidate {
        dst: place.local,
        op: *op,
        lhs: lhs.clone(),
        rhs: rhs.clone(),
        span: *span,
    })
}

fn vectorize_function(f: &mut Function) -> bool {
    let mut borrowed = BTreeSet::new();
    for bb in &f.blocks {
        for s in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. },
                ..
            } = s
            {
                borrowed.insert(place.local);
            }
        }
    }

    let mut changed = false;
    for bi in 0..f.blocks.len() {
        let old_stmts = f.blocks[bi].stmts.clone();
        let mut new_stmts: Vec<Statement> = Vec::with_capacity(old_stmts.len());
        let mut i = 0;
        let mut block_changed = false;

        while i < old_stmts.len() {
            let Some(first) = as_candidate(f, &borrowed, &old_stmts[i]) else {
                new_stmts.push(old_stmts[i].clone());
                i += 1;
                continue;
            };
            let mut group = vec![first.clone()];
            let mut written: BTreeSet<LocalId> = BTreeSet::new();
            written.insert(first.dst);
            let mut j = i + 1;
            while j < old_stmts.len() && group.len() < 4 {
                let Some(cand) = as_candidate(f, &borrowed, &old_stmts[j]) else {
                    break;
                };
                if cand.op != first.op {
                    break;
                }
                // Reject any cross-lane data dependency (RAW or WAW).
                let reads_prev = op_local(&cand.lhs).is_some_and(|l| written.contains(&l))
                    || op_local(&cand.rhs).is_some_and(|l| written.contains(&l));
                if reads_prev || written.contains(&cand.dst) {
                    break;
                }
                written.insert(cand.dst);
                group.push(cand);
                j += 1;
            }

            // Require at least 3 independent lanes to outweigh pack/unpack overhead,
            // or 2 lanes when operands are non-trivial.
            let lanes = group.len();
            if lanes >= 3 || lanes == 2 {
                if let (Some(vop), Some((vty, vkind))) =
                    (vec_op_for(first.op), vec_type_and_kind(lanes))
                {
                    let mut alloc_tmp = |prefix: &str| {
                        let id = LocalId(f.locals.len() as u32);
                        f.locals.push(LocalDecl {
                            id,
                            is_temporary: true,
                            name: format!("{prefix}_{id}"),
                            ty: vty.clone(),
                            mutable: true,
                            span: first.span,
                        });
                        id
                    };
                    let lhs_v = alloc_tmp("__vec_l");
                    let rhs_v = alloc_tmp("__vec_r");
                    let out_v = alloc_tmp("__vec_o");
                    new_stmts.push(Statement::Assign {
                        place: Place::local(lhs_v),
                        rvalue: Rvalue::Aggregate {
                            kind: vkind.clone(),
                            operands: group.iter().map(|c| c.lhs.clone()).collect(),
                        },
                        span: first.span,
                    });
                    new_stmts.push(Statement::Assign {
                        place: Place::local(rhs_v),
                        rvalue: Rvalue::Aggregate {
                            kind: vkind,
                            operands: group.iter().map(|c| c.rhs.clone()).collect(),
                        },
                        span: first.span,
                    });
                    new_stmts.push(Statement::Assign {
                        place: Place::local(out_v),
                        rvalue: Rvalue::BinaryOp {
                            op: vop,
                            lhs: Operand::copy_local(lhs_v),
                            rhs: Operand::copy_local(rhs_v),
                        },
                        span: first.span,
                    });
                    for (lane_idx, c) in group.iter().enumerate() {
                        new_stmts.push(Statement::Assign {
                            place: Place::local(c.dst),
                            rvalue: Rvalue::Use(Operand::Copy(Place::local(out_v).field(lane_idx as u32))),
                            span: c.span,
                        });
                    }
                    block_changed = true;
                    i = j;
                    continue;
                }
            }
            new_stmts.push(old_stmts[i].clone());
            i += 1;
        }

        if block_changed {
            f.blocks[bi].stmts = new_stmts;
            changed = true;
        }
    }
    changed
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    match mode {
        OptMode::None | OptMode::Size => return 0,
        OptMode::Speed | OptMode::ProfileGuided(_) => {}
    }
    let mut changed = 0usize;
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() || f.gpu_stage.is_some() {
            continue;
        }
        if let OptMode::ProfileGuided(p) = mode {
            if p.func_count(&f.name) < 10 {
                continue;
            }
        }
        if vectorize_function(f) {
            changed += 1;
        }
    }
    changed
}
