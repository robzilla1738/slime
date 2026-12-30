//! Pass 4: Sound bounds-check and overflow-check elimination.
//!
//! Uses exact `i128` forward interval propagation with loop widening and
//! branch-edge narrowing (invalidating on borrows, swaps, calls, drops, and
//! mutations) to:
//! 1. Rewrite `CheckedAdd`/`CheckedSub`/`CheckedMul` to `WrapAdd`/`WrapSub`/`WrapMul`
//!    only when the exact `i128` result range is proved to fit inside the target type.
//! 2. Remove `Statement::Assert` only when its condition is statically `true` or
//!    strictly dominated by an identical `Assert` with unchanged unborrowed operand.

use std::collections::{BTreeSet, VecDeque};

use crate::ir::{
    BinOp, ConstValue, Function, Module, Operand, Rvalue, Statement, Terminator,
};
use crate::opt::OptMode;
use crate::types::{BlockId, LocalId, Type};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    lo: i128,
    hi: i128,
}

impl Range {
    fn for_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::I32 => Some(Self { lo: i32::MIN as i128, hi: i32::MAX as i128 }),
            Type::U32 => Some(Self { lo: 0, hi: u32::MAX as i128 }),
            Type::I64 => Some(Self { lo: i64::MIN as i128, hi: i64::MAX as i128 }),
            Type::U64 => Some(Self { lo: 0, hi: u64::MAX as i128 }),
            _ => None,
        }
    }

    fn exact(v: i128) -> Self {
        Self { lo: v, hi: v }
    }

    fn join(self, other: Self) -> Self {
        Self { lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }

    fn intersect(self, other: Self) -> Self {
        Self { lo: self.lo.max(other.lo), hi: self.hi.min(other.hi) }
    }

    fn fits_in(self, bounds: Self) -> bool {
        self.lo >= bounds.lo && self.hi <= bounds.hi
    }

    fn widen(prev: Self, next: Self, bounds: Self) -> Self {
        Self {
            lo: if next.lo < prev.lo { bounds.lo } else { prev.lo },
            hi: if next.hi > prev.hi { bounds.hi } else { prev.hi },
        }
    }
}

fn const_i128(c: &ConstValue) -> Option<i128> {
    match *c {
        ConstValue::I32(v) => Some(v as i128),
        ConstValue::U32(v) => Some(v as i128),
        ConstValue::I64(v) => Some(v as i128),
        ConstValue::U64(v) => Some(v as i128),
        _ => None,
    }
}

fn plain_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    }
}

fn op_range(env: &[Option<Range>], op: &Operand) -> Option<Range> {
    match op {
        Operand::Const(c) => const_i128(c).map(Range::exact),
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => env.get(p.local.index()).copied().flatten(),
        _ => None,
    }
}

fn exact_checked_range(op: BinOp, lhs: Range, rhs: Range) -> Option<Range> {
    match op {
        BinOp::CheckedAdd => Some(Range {
            lo: lhs.lo.checked_add(rhs.lo)?,
            hi: lhs.hi.checked_add(rhs.hi)?,
        }),
        BinOp::CheckedSub => Some(Range {
            lo: lhs.lo.checked_sub(rhs.hi)?,
            hi: lhs.hi.checked_sub(rhs.lo)?,
        }),
        BinOp::CheckedMul => {
            let p0 = lhs.lo.checked_mul(rhs.lo)?;
            let p1 = lhs.lo.checked_mul(rhs.hi)?;
            let p2 = lhs.hi.checked_mul(rhs.lo)?;
            let p3 = lhs.hi.checked_mul(rhs.hi)?;
            Some(Range {
                lo: p0.min(p1).min(p2).min(p3),
                hi: p0.max(p1).max(p2).max(p3),
            })
        }
        _ => None,
    }
}

fn eval_range(op: BinOp, lhs: Range, rhs: Range, bounds: Range) -> Range {
    if let Some(exact) = exact_checked_range(op, lhs, rhs) {
        if exact.fits_in(bounds) {
            return exact;
        }
    }
    match op {
        BinOp::BitAnd => {
            if rhs.lo == rhs.hi && rhs.lo >= 0 {
                return Range { lo: 0, hi: rhs.hi }.intersect(bounds);
            }
            if lhs.lo == lhs.hi && lhs.lo >= 0 {
                return Range { lo: 0, hi: lhs.hi }.intersect(bounds);
            }
            bounds
        }
        BinOp::CheckedRem => {
            if rhs.lo == rhs.hi && rhs.lo > 0 {
                let d = rhs.lo;
                let r = if lhs.lo >= 0 {
                    Range { lo: 0, hi: d - 1 }
                } else {
                    Range { lo: -(d - 1), hi: d - 1 }
                };
                return r.intersect(bounds);
            }
            bounds
        }
        _ => bounds,
    }
}

fn invalidate(
    lid: usize,
    bounds: &[Option<Range>],
    env: &mut [Option<Range>],
    preds: &mut [Option<(LocalId, BinOp, Operand)>],
) {
    if let Some(b) = bounds.get(lid).copied().flatten() {
        env[lid] = Some(b);
    }
    preds[lid] = None;
    let target = LocalId(lid as u32);
    for slot in preds.iter_mut() {
        let kill = matches!(
            slot,
            Some((xl, _, rhs)) if *xl == target || plain_local(rhs) == Some(target)
        );
        if kill {
            *slot = None;
        }
    }
}

fn invalidate_borrowed(
    borrowed: &BTreeSet<LocalId>,
    bounds: &[Option<Range>],
    env: &mut [Option<Range>],
    preds: &mut [Option<(LocalId, BinOp, Operand)>],
) {
    for &b in borrowed {
        invalidate(b.index(), bounds, env, preds);
    }
}

fn step_stmt_env(
    stmt: &Statement,
    bounds: &[Option<Range>],
    borrowed: &BTreeSet<LocalId>,
    env: &mut [Option<Range>],
    preds: &mut [Option<(LocalId, BinOp, Operand)>],
) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            let li = place.local.index();
            if !place.is_plain_local() || borrowed.contains(&place.local) {
                invalidate(li, bounds, env, preds);
                return;
            }
            if bounds[li].is_none() {
                let saved = match rvalue {
                    Rvalue::BinaryOp { op, lhs, rhs }
                        if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) =>
                    {
                        plain_local(lhs)
                            .filter(|xl| {
                                xl.index() != li
                                    && !borrowed.contains(xl)
                                    && plain_local(rhs)
                                        .is_none_or(|rl| rl.index() != li && !borrowed.contains(&rl))
                            })
                            .map(|xl| (xl, *op, rhs.clone()))
                    }
                    _ => None,
                };
                invalidate(li, bounds, env, preds);
                preds[li] = saved;
                return;
            }
            let b = bounds[li].unwrap_or(Range { lo: i128::MIN, hi: i128::MAX });
            let next = match rvalue {
                Rvalue::Use(op) => op_range(env, op).map(|r| r.intersect(b)).unwrap_or(b),
                Rvalue::BinaryOp { op, lhs, rhs } => match (op_range(env, lhs), op_range(env, rhs)) {
                    (Some(lr), Some(rr)) => eval_range(*op, lr, rr, b),
                    _ => b,
                },
                _ => b,
            };
            invalidate(li, bounds, env, preds);
            env[li] = Some(next);
        }
        Statement::Swap { a, b, .. } => {
            invalidate(a.local.index(), bounds, env, preds);
            invalidate(b.local.index(), bounds, env, preds);
        }
        Statement::TableRemove { table, dst, .. }
        | Statement::TableSwapRemove { table, dst, .. } => {
            invalidate(table.local.index(), bounds, env, preds);
            if let Some(d) = dst {
                invalidate(d.local.index(), bounds, env, preds);
            }
        }
        Statement::TableTake { table, dst, .. } => {
            invalidate(table.local.index(), bounds, env, preds);
            invalidate(dst.local.index(), bounds, env, preds);
        }
        Statement::ColumnsPop { columns, dst, .. }
        | Statement::ColumnsRemove { columns, dst, .. }
        | Statement::ColumnsSwapRemove { columns, dst, .. } => {
            invalidate(columns.local.index(), bounds, env, preds);
            if let Some(d) = dst {
                invalidate(d.local.index(), bounds, env, preds);
            }
        }
        Statement::ColumnsWithAt { columns, dst, .. } => {
            invalidate(columns.local.index(), bounds, env, preds);
            if let Some(d) = dst {
                invalidate(d.local.index(), bounds, env, preds);
            }
            invalidate_borrowed(borrowed, bounds, env, preds);
        }
        Statement::TableRetainMut { table, .. }
        | Statement::TablePairMut { table, .. }
        | Statement::TableForEachPairMut { table, .. } => {
            invalidate(table.local.index(), bounds, env, preds);
            invalidate_borrowed(borrowed, bounds, env, preds);
        }
        Statement::ColumnsRetainMut { columns, .. } => {
            invalidate(columns.local.index(), bounds, env, preds);
            invalidate_borrowed(borrowed, bounds, env, preds);
        }
        Statement::CapabilityCall { dst, .. } => {
            if let Some(d) = dst {
                invalidate(d.local.index(), bounds, env, preds);
            }
            invalidate_borrowed(borrowed, bounds, env, preds);
        }
        Statement::Drop { place, .. } => invalidate(place.local.index(), bounds, env, preds),
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
            invalidate(local.index(), bounds, env, preds);
        }
        Statement::TableReserve { table, .. }
        | Statement::TableSet { table, .. }
        | Statement::TableSetAt { table, .. } => {
            invalidate(table.local.index(), bounds, env, preds);
        }
        Statement::ColumnsReserve { columns, .. }
        | Statement::ColumnsClear { columns, .. }
        | Statement::ColumnsPush { columns, .. }
        | Statement::ColumnsSetAt { columns, .. } => {
            invalidate(columns.local.index(), bounds, env, preds);
        }
        Statement::WriteGlobal { .. }
        | Statement::Print { .. }
        | Statement::Assert { .. }
        | Statement::Nop { .. } => {}
    }
}

fn eliminate_in_function(f: &mut Function) -> bool {
    let nblocks = f.blocks.len();
    let nlocals = f.locals.len();
    if nblocks == 0 {
        return false;
    }
    let bounds: Vec<Option<Range>> = f.locals.iter().map(|l| Range::for_type(&l.ty)).collect();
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

    let mut in_envs: Vec<Option<Vec<Option<Range>>>> = vec![None; nblocks];
    let mut visits = vec![0u32; nblocks];
    in_envs[f.entry_block.index()] = Some(bounds.clone());
    let mut queue = VecDeque::new();
    queue.push_back(f.entry_block);
    let mut preds_cmp: Vec<Option<(LocalId, BinOp, Operand)>> = vec![None; nlocals];

    while let Some(bid) = queue.pop_front() {
        let Some(mut env) = in_envs[bid.index()].clone() else {
            continue;
        };
        visits[bid.index()] += 1;
        preds_cmp.fill(None);
        let bb = &f.blocks[bid.index()];
        for stmt in &bb.stmts {
            step_stmt_env(stmt, &bounds, &borrowed, &mut env, &mut preds_cmp);
        }

        let mut push_edge = |target: BlockId, edge_env: Vec<Option<Range>>| {
            let ti = target.index();
            if ti >= nblocks {
                return;
            }
            let merged = match &in_envs[ti] {
                None => edge_env,
                Some(prev) => {
                    let mut out = prev.clone();
                    let mut any = false;
                    for i in 0..nlocals {
                        let Some(b) = bounds[i] else { continue };
                        let p = prev[i].unwrap_or(b);
                        let n = edge_env[i].unwrap_or(b);
                        let j = p.join(n);
                        let res = if visits[ti] >= 2 { Range::widen(p, j, b) } else { j };
                        if res != p {
                            any = true;
                        }
                        out[i] = Some(res);
                    }
                    if !any {
                        return;
                    }
                    out
                }
            };
            in_envs[ti] = Some(merged);
            queue.push_back(target);
        };

        match &bb.terminator {
            Terminator::Goto(t) => push_edge(*t, env),
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let mut then_env = env.clone();
                let mut else_env = env;
                if let Some(cid) = plain_local(cond) {
                    if let Some((xl, cmp, rhs)) = preds_cmp[cid.index()].clone() {
                        if let (Some(xb), Some(rr)) = (bounds[xl.index()], op_range(&then_env, &rhs)) {
                            let xr = then_env[xl.index()].unwrap_or(xb);
                            let (tr, er) = match cmp {
                                BinOp::Lt => (
                                    Range { lo: xr.lo, hi: xr.hi.min(rr.hi.saturating_sub(1)) },
                                    Range { lo: xr.lo.max(rr.lo), hi: xr.hi },
                                ),
                                BinOp::Le => (
                                    Range { lo: xr.lo, hi: xr.hi.min(rr.hi) },
                                    Range { lo: xr.lo.max(rr.lo.saturating_add(1)), hi: xr.hi },
                                ),
                                BinOp::Gt => (
                                    Range { lo: xr.lo.max(rr.lo.saturating_add(1)), hi: xr.hi },
                                    Range { lo: xr.lo, hi: xr.hi.min(rr.hi) },
                                ),
                                BinOp::Ge => (
                                    Range { lo: xr.lo.max(rr.lo), hi: xr.hi },
                                    Range { lo: xr.lo, hi: xr.hi.min(rr.hi.saturating_sub(1)) },
                                ),
                                _ => (xr, xr),
                            };
                            if tr.lo <= tr.hi {
                                then_env[xl.index()] = Some(tr.intersect(xb));
                            }
                            if er.lo <= er.hi {
                                else_env[xl.index()] = Some(er.intersect(xb));
                            }
                        }
                    }
                }
                push_edge(*then_block, then_env);
                push_edge(*else_block, else_env);
            }
            Terminator::SwitchInt { targets, otherwise, .. } => {
                for (_, tb) in targets {
                    push_edge(*tb, env.clone());
                }
                push_edge(*otherwise, env);
            }
            Terminator::Call { dst, next, .. } => {
                let mut cenv = env;
                if let Some(d) = dst {
                    if let Some(b) = bounds[d.local.index()] {
                        cenv[d.local.index()] = Some(b);
                    }
                }
                for &b_lid in &borrowed {
                    if let Some(b) = bounds[b_lid.index()] {
                        cenv[b_lid.index()] = Some(b);
                    }
                }
                push_edge(*next, cenv);
            }
            Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    let mut changed = false;
    for bi in 0..nblocks {
        let Some(mut env) = in_envs[bi].clone() else {
            continue;
        };
        let mut local_preds = vec![None; nlocals];
        let mut proved_asserts: BTreeSet<LocalId> = BTreeSet::new();
        let stmts = &mut f.blocks[bi].stmts;
        let mut keep = vec![true; stmts.len()];
        for (si, stmt) in stmts.iter_mut().enumerate() {
            match stmt {
                Statement::Assert { cond, .. } => {
                    if matches!(cond, Operand::Const(ConstValue::Bool(true))) {
                        keep[si] = false;
                        changed = true;
                        continue;
                    }
                    if let Some(cid) = plain_local(cond) {
                        if !borrowed.contains(&cid) && proved_asserts.contains(&cid) {
                            keep[si] = false;
                            changed = true;
                            continue;
                        }
                        if !borrowed.contains(&cid) {
                            proved_asserts.insert(cid);
                        }
                    }
                }
                Statement::Assign { place, rvalue, .. } => {
                    let li = place.local.index();
                    proved_asserts.remove(&place.local);
                    if place.is_plain_local() && !borrowed.contains(&place.local) {
                        if let Some(b) = bounds[li] {
                            if let Rvalue::BinaryOp { op, lhs, rhs } = rvalue {
                                if let (Some(lr), Some(rr)) = (op_range(&env, lhs), op_range(&env, rhs)) {
                                    if let Some(exact) = exact_checked_range(*op, lr, rr) {
                                        if exact.fits_in(b) {
                                            *op = match *op {
                                                BinOp::CheckedAdd => BinOp::WrapAdd,
                                                BinOp::CheckedSub => BinOp::WrapSub,
                                                BinOp::CheckedMul => BinOp::WrapMul,
                                                other => other,
                                            };
                                            changed = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    step_stmt_env(stmt, &bounds, &borrowed, &mut env, &mut local_preds);
                }
                _ => {
                    // Any mutating/effectful statement conservatively clears proved assert locals if affected.
                    if matches!(stmt, Statement::Swap { .. } | Statement::Drop { .. } | Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::CapabilityCall { .. } | Statement::TableRetainMut { .. } | Statement::ColumnsRetainMut { .. } | Statement::TablePairMut { .. } | Statement::TableForEachPairMut { .. } | Statement::ColumnsWithAt { .. }) {
                        proved_asserts.clear();
                    }
                    step_stmt_env(stmt, &bounds, &borrowed, &mut env, &mut local_preds);
                }
            }
        }
        if keep.iter().any(|&k| !k) {
            let mut idx = 0;
            stmts.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
        }
    }
    changed
}

pub(crate) fn run(module: &mut Module, mode: &OptMode) -> usize {
    if matches!(mode, OptMode::None) {
        return 0;
    }
    let mut changed = 0usize;
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() {
            continue;
        }
        if eliminate_in_function(f) {
            changed += 1;
        }
    }
    changed
}
