//! Sound MIR bounds/overflow check elimination, loop-invariant assert hoisting,
//! and preheader overflow-guard versioning.
//!
//! Safety invariants:
//! - Every `CheckedAdd`/`CheckedSub`/`CheckedMul` rewritten to `Wrap*` is proved
//!   non-overflowing in exact `i128` arithmetic (either via forward interval
//!   propagation with widening/narrowing, or via the induction theorem that
//!   `i < limit` in the same fixed-width integer type implies `i + 1` cannot
//!   overflow, and `i > lo` implies `i - 1` cannot underflow).
//! - Every removed `Assert` is proved statically `true` from exact `i128`
//!   intervals or dominated by an identical unborrowed `Assert`.
//! - Loop-invariant `Assert` hoisting only fires when the assertion depends on
//!   unmodified loop-invariant locals and executes before any side effect or
//!   trap on iteration 0 (guarded by the loop-entry condition if in the body).
//! - Preheader overflow-guard loop versioning keeps the original checked loop
//!   verbatim on the slow path, preserving exact trap codes and trap order.

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::ir::{
    BinOp, CastKind, ConstValue, Function, LocalDecl, Module, Operand, Place, Rvalue, Statement,
    Terminator,
};
use crate::types::{BlockId, LocalId, Type};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoundsHoistStats {
    pub checks_eliminated: usize,
    pub asserts_removed: usize,
    pub asserts_hoisted: usize,
    pub loops_versioned: usize,
}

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

#[derive(Clone, Debug)]
struct RelFact {
    lhs: LocalId,
    op: BinOp,
    rhs: Operand,
}

fn const_i128(c: &ConstValue) -> Option<i128> {
    match *c {
        ConstValue::I32(v) => Some(i128::from(v)),
        ConstValue::U32(v) => Some(i128::from(v)),
        ConstValue::I64(v) => Some(i128::from(v)),
        ConstValue::U64(v) => Some(i128::from(v)),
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
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
            env.get(p.local.index()).copied().flatten()
        }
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

fn cmp_always_true(op: BinOp, lr: Range, rr: Range) -> bool {
    match op {
        BinOp::Lt => lr.hi < rr.lo,
        BinOp::Le => lr.hi <= rr.lo,
        BinOp::Gt => lr.lo > rr.hi,
        BinOp::Ge => lr.lo >= rr.hi,
        BinOp::Eq => lr.lo == lr.hi && rr.lo == rr.hi && lr.lo == rr.lo,
        BinOp::Ne => lr.hi < rr.lo || lr.lo > rr.hi,
        _ => false,
    }
}

fn flip_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Lt => Some(BinOp::Ge),
        BinOp::Le => Some(BinOp::Gt),
        BinOp::Gt => Some(BinOp::Le),
        BinOp::Ge => Some(BinOp::Lt),
        BinOp::Eq => Some(BinOp::Ne),
        BinOp::Ne => Some(BinOp::Eq),
        _ => None,
    }
}

fn is_rel_cmp(op: BinOp) -> bool {
    matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne)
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
                if lhs.lo >= 0 {
                    return Range { lo: 0, hi: d - 1 }.intersect(bounds);
                }
                return Range { lo: -(d - 1), hi: d - 1 }.intersect(bounds);
            }
            bounds
        }
        BinOp::CheckedDiv => {
            if rhs.lo == rhs.hi && rhs.lo > 1 && lhs.lo >= 0 {
                return Range { lo: lhs.lo / rhs.lo, hi: lhs.hi / rhs.lo }.intersect(bounds);
            }
            bounds
        }
        BinOp::Shr => {
            if rhs.lo == rhs.hi && rhs.lo >= 0 && rhs.lo < 64 && lhs.lo >= 0 {
                return Range {
                    lo: lhs.lo >> (rhs.lo as u32),
                    hi: lhs.hi >> (rhs.lo as u32),
                }
                .intersect(bounds);
            }
            bounds
        }
        _ => bounds,
    }
}

fn borrowed_locals(f: &Function) -> BTreeSet<LocalId> {
    let mut out = BTreeSet::new();
    for bb in &f.blocks {
        for stmt in &bb.stmts {
            if let Statement::Assign {
                rvalue: Rvalue::Borrow { place, .. } | Rvalue::Subslice { place, .. },
                ..
            } = stmt
            {
                out.insert(place.local);
            }
        }
    }
    out
}

fn invalidate_local(
    lid: LocalId,
    bounds: &[Option<Range>],
    env: &mut [Option<Range>],
    preds: &mut [Option<RelFact>],
    rels: &mut Vec<RelFact>,
) {
    let li = lid.index();
    if let Some(b) = bounds.get(li).copied().flatten() {
        env[li] = Some(b);
    }
    preds[li] = None;
    preds.iter_mut().for_each(|slot| {
        if let Some(rf) = slot {
            if rf.lhs == lid || plain_local(&rf.rhs) == Some(lid) {
                *slot = None;
            }
        }
    });
    rels.retain(|rf| rf.lhs != lid && plain_local(&rf.rhs) != Some(lid));
}

fn step_stmt(
    stmt: &Statement,
    bounds: &[Option<Range>],
    borrowed: &BTreeSet<LocalId>,
    env: &mut [Option<Range>],
    preds: &mut [Option<RelFact>],
    rels: &mut Vec<RelFact>,
) {
    match stmt {
        Statement::Nop { .. } | Statement::Print { .. } | Statement::WriteGlobal { .. } => {}
        Statement::Assert { cond, .. } => {
            if let Some(cid) = plain_local(cond) {
                if let Some(rf) = preds.get(cid.index()).cloned().flatten() {
                    if !borrowed.contains(&rf.lhs) {
                        if let Some(xb) = bounds.get(rf.lhs.index()).copied().flatten() {
                            if let Some(rr) = op_range(env, &rf.rhs) {
                                let xr = env[rf.lhs.index()].unwrap_or(xb);
                                if let Some(nr) = narrow_range(xr, rf.op, rr) {
                                    let inter = nr.intersect(xb);
                                    if inter.lo <= inter.hi {
                                        env[rf.lhs.index()] = Some(inter);
                                    }
                                }
                            }
                        }
                        if !rels.iter().any(|r| r.lhs == rf.lhs && r.op == rf.op && r.rhs == rf.rhs)
                        {
                            rels.push(rf);
                        }
                    }
                }
            }
        }
        Statement::Assign { place, rvalue, .. } => {
            let li = place.local.index();
            invalidate_local(place.local, bounds, env, preds, rels);
            if !place.is_plain_local() || borrowed.contains(&place.local) {
                return;
            }
            match rvalue {
                Rvalue::Use(op) => {
                    if let Some(b) = bounds.get(li).copied().flatten() {
                        if let Some(r) = op_range(env, op) {
                            env[li] = Some(r.intersect(b));
                        }
                    }
                }
                Rvalue::BinaryOp { op, lhs, rhs } => {
                    if is_rel_cmp(*op) {
                        if let Some(xl) = plain_local(lhs) {
                            if !borrowed.contains(&xl) {
                                preds[li] = Some(RelFact {
                                    lhs: xl,
                                    op: *op,
                                    rhs: rhs.clone(),
                                });
                            }
                        }
                    } else if let Some(b) = bounds.get(li).copied().flatten() {
                        if let (Some(lr), Some(rr)) = (op_range(env, lhs), op_range(env, rhs)) {
                            env[li] = Some(eval_range(*op, lr, rr, b));
                        }
                    }
                }
                Rvalue::Cast { operand, .. } => {
                    if let Some(b) = bounds.get(li).copied().flatten() {
                        if let Some(r) = op_range(env, operand) {
                            if r.fits_in(b) {
                                env[li] = Some(r);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Statement::Swap { a, b, .. } => {
            invalidate_local(a.local, bounds, env, preds, rels);
            invalidate_local(b.local, bounds, env, preds, rels);
            for &bl in borrowed {
                invalidate_local(bl, bounds, env, preds, rels);
            }
        }
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
            invalidate_local(*local, bounds, env, preds, rels);
        }
        Statement::CapabilityCall { dst, .. } => {
            if let Some(d) = dst {
                invalidate_local(d.local, bounds, env, preds, rels);
            }
            for &bl in borrowed {
                invalidate_local(bl, bounds, env, preds, rels);
            }
        }
        Statement::TableRemove { dst, .. }
        | Statement::TableSwapRemove { dst, .. }
        | Statement::ColumnsPop { dst, .. }
        | Statement::ColumnsRemove { dst, .. }
        | Statement::ColumnsSwapRemove { dst, .. }
        | Statement::ColumnsWithAt { dst, .. } => {
            if let Some(d) = dst {
                invalidate_local(d.local, bounds, env, preds, rels);
            }
            for &bl in borrowed {
                invalidate_local(bl, bounds, env, preds, rels);
            }
        }
        Statement::TableTake { dst, .. } => {
            invalidate_local(dst.local, bounds, env, preds, rels);
            for &bl in borrowed {
                invalidate_local(bl, bounds, env, preds, rels);
            }
        }
        Statement::Drop { .. }
        | Statement::TableReserve { .. }
        | Statement::TableSet { .. }
        | Statement::TableSetAt { .. }
        | Statement::TableRetainMut { .. }
        | Statement::TablePairMut { .. }
        | Statement::TableForEachPairMut { .. }
        | Statement::ColumnsReserve { .. }
        | Statement::ColumnsClear { .. }
        | Statement::ColumnsPush { .. }
        | Statement::ColumnsSetAt { .. }
        | Statement::ColumnsRetainMut { .. } => {
            for &bl in borrowed {
                invalidate_local(bl, bounds, env, preds, rels);
            }
        }
    }
}

fn narrow_range(xr: Range, op: BinOp, rr: Range) -> Option<Range> {
    let r = match op {
        BinOp::Lt => Range { lo: xr.lo, hi: xr.hi.min(rr.hi.checked_sub(1)?) },
        BinOp::Le => Range { lo: xr.lo, hi: xr.hi.min(rr.hi) },
        BinOp::Gt => Range { lo: xr.lo.max(rr.lo.checked_add(1)?), hi: xr.hi },
        BinOp::Ge => Range { lo: xr.lo.max(rr.lo), hi: xr.hi },
        BinOp::Eq => xr.intersect(rr),
        BinOp::Ne => {
            if rr.lo == rr.hi {
                if xr.lo == rr.lo {
                    Range { lo: xr.lo.checked_add(1)?, hi: xr.hi }
                } else if xr.hi == rr.hi {
                    Range { lo: xr.lo, hi: xr.hi.checked_sub(1)? }
                } else {
                    xr
                }
            } else {
                xr
            }
        }
        _ => return None,
    };
    (r.lo <= r.hi).then_some(r)
}

fn rels_prove_no_overflow(
    local_tys: &[Type],
    rels: &[RelFact],
    op: BinOp,
    lhs: &Operand,
    rhs: &Operand,
) -> bool {
    let Some(xl) = plain_local(lhs) else {
        return false;
    };
    let xty = &local_tys[xl.index()];
    let Some(const_v) = (match rhs {
        Operand::Const(c) => const_i128(c),
        _ => None,
    }) else {
        return false;
    };
    // Exact fixed-width theorem: if `xl < limit` (same integer type), `xl + 1`
    // cannot overflow; if `xl > lo` (same integer type), `xl - 1` cannot underflow.
    if op == BinOp::CheckedAdd && const_v == 1 {
        return rels.iter().any(|rf| {
            if rf.lhs != xl || rf.op != BinOp::Lt {
                return false;
            }
            match &rf.rhs {
                Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                    local_tys[p.local.index()] == *xty
                }
                Operand::Const(c) => const_i128(c).is_some() && c.ty() == *xty,
                _ => false,
            }
        });
    }
    if op == BinOp::CheckedSub && const_v == 1 {
        return rels.iter().any(|rf| {
            if rf.lhs != xl || rf.op != BinOp::Gt {
                return false;
            }
            match &rf.rhs {
                Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                    local_tys[p.local.index()] == *xty
                }
                Operand::Const(c) => const_i128(c).is_some() && c.ty() == *xty,
                _ => false,
            }
        });
    }
    false
}

fn eliminate_intervals_and_induction(f: &mut Function, stats: &mut BoundsHoistStats) -> bool {
    let nblocks = f.blocks.len();
    let nlocals = f.locals.len();
    if nblocks == 0 {
        return false;
    }
    let bounds: Vec<Option<Range>> = f.locals.iter().map(|l| Range::for_type(&l.ty)).collect();
    let borrowed = borrowed_locals(f);

    let mut in_envs: Vec<Option<Vec<Option<Range>>>> = vec![None; nblocks];
    let mut in_rels: Vec<Option<Vec<RelFact>>> = vec![None; nblocks];
    let mut visits = vec![0usize; nblocks];
    let mut saturated = vec![false; nblocks];
    let mut queue = VecDeque::new();

    let entry_env = bounds.clone();
    in_envs[f.entry_block.index()] = Some(entry_env);
    in_rels[f.entry_block.index()] = Some(Vec::new());
    queue.push_back(f.entry_block);

    while let Some(bid) = queue.pop_front() {
        let bi = bid.index();
        visits[bi] += 1;
        if visits[bi] > 16 {
            if !saturated[bi] {
                saturated[bi] = true;
                in_envs[bi] = Some(bounds.clone());
                in_rels[bi] = Some(Vec::new());
                for s in f.blocks[bi].terminator.successors() {
                    let si = s.index();
                    if si < nblocks && !saturated[si] {
                        in_envs[si] = Some(bounds.clone());
                        in_rels[si] = Some(Vec::new());
                        queue.push_back(s);
                    }
                }
            }
            continue;
        }
        let Some(mut env) = in_envs[bi].clone() else {
            continue;
        };
        let mut rels = in_rels[bi].clone().unwrap_or_default();
        let mut preds: Vec<Option<RelFact>> = vec![None; nlocals];
        let bb = &f.blocks[bi];
        for stmt in &bb.stmts {
            step_stmt(stmt, &bounds, &borrowed, &mut env, &mut preds, &mut rels);
        }

        let mut push_edge = |target: BlockId, edge_env: Vec<Option<Range>>, edge_rels: Vec<RelFact>| {
            let ti = target.index();
            let env_changed = match &in_envs[ti] {
                None => {
                    in_envs[ti] = Some(edge_env);
                    true
                }
                Some(prev) => {
                    let mut out = prev.clone();
                    let mut diff = false;
                    for i in 0..nlocals {
                        if let (Some(pr), Some(nr), Some(b)) = (prev[i], edge_env[i], bounds[i]) {
                            let joined = pr.join(nr);
                            if joined != pr {
                                out[i] = Some(if visits[ti] >= 2 {
                                    Range::widen(pr, joined, b)
                                } else {
                                    joined
                                });
                                diff = true;
                            }
                        }
                    }
                    if diff {
                        in_envs[ti] = Some(out);
                    }
                    diff
                }
            };
            let rel_changed = match &in_rels[ti] {
                None => {
                    in_rels[ti] = Some(edge_rels);
                    true
                }
                Some(prev) => {
                    let inter: Vec<RelFact> = prev
                        .iter()
                        .filter(|p| {
                            edge_rels
                                .iter()
                                .any(|e| e.lhs == p.lhs && e.op == p.op && e.rhs == p.rhs)
                        })
                        .cloned()
                        .collect();
                    let diff = inter.len() != prev.len();
                    if diff {
                        in_rels[ti] = Some(inter);
                    }
                    diff
                }
            };
            if env_changed || rel_changed {
                queue.push_back(target);
            }
        };

        match &bb.terminator {
            Terminator::Goto(t) => push_edge(*t, env, rels),
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let mut then_env = env.clone();
                let mut else_env = env;
                let mut then_rels = rels.clone();
                let mut else_rels = rels;
                if let Some(cid) = plain_local(cond) {
                    if let Some(rf) = preds[cid.index()].clone() {
                        if let (Some(xb), Some(rr)) =
                            (bounds[rf.lhs.index()], op_range(&then_env, &rf.rhs))
                        {
                            let xr = then_env[rf.lhs.index()].unwrap_or(xb);
                            if let Some(tr) = narrow_range(xr, rf.op, rr) {
                                then_env[rf.lhs.index()] = Some(tr.intersect(xb));
                            }
                            if let Some(fop) = flip_cmp(rf.op) {
                                if let Some(er) = narrow_range(xr, fop, rr) {
                                    else_env[rf.lhs.index()] = Some(er.intersect(xb));
                                }
                            }
                        }
                        if !then_rels
                            .iter()
                            .any(|r| r.lhs == rf.lhs && r.op == rf.op && r.rhs == rf.rhs)
                        {
                            then_rels.push(rf.clone());
                        }
                        if let Some(fop) = flip_cmp(rf.op) {
                            if !else_rels
                                .iter()
                                .any(|r| r.lhs == rf.lhs && r.op == fop && r.rhs == rf.rhs)
                            {
                                else_rels.push(RelFact { lhs: rf.lhs, op: fop, rhs: rf.rhs });
                            }
                        }
                    }
                }
                push_edge(*then_block, then_env, then_rels);
                push_edge(*else_block, else_env, else_rels);
            }
            Terminator::SwitchInt { targets, otherwise, .. } => {
                for (_, tb) in targets {
                    push_edge(*tb, env.clone(), rels.clone());
                }
                push_edge(*otherwise, env, rels);
            }
            Terminator::Call { dst, next, .. } => {
                if let Some(d) = dst {
                    invalidate_local(d.local, &bounds, &mut env, &mut preds, &mut rels);
                }
                for &bl in &borrowed {
                    invalidate_local(bl, &bounds, &mut env, &mut preds, &mut rels);
                }
                push_edge(*next, env, rels);
            }
            Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    let local_tys: Vec<Type> = f.locals.iter().map(|l| l.ty.clone()).collect();
    let mut changed = false;
    for bi in 0..nblocks {
        let Some(mut env) = in_envs[bi].clone() else {
            continue;
        };
        let mut rels = in_rels[bi].clone().unwrap_or_default();
        let mut preds: Vec<Option<RelFact>> = vec![None; nlocals];
        let mut proved_asserts: BTreeSet<LocalId> = BTreeSet::new();
        let mut keep = vec![true; f.blocks[bi].stmts.len()];

        for si in 0..f.blocks[bi].stmts.len() {
            match &mut f.blocks[bi].stmts[si] {
                Statement::Assert { cond, .. } => {
                    if matches!(cond, Operand::Const(ConstValue::Bool(true))) {
                        keep[si] = false;
                        stats.asserts_removed += 1;
                        changed = true;
                        continue;
                    }
                    if let Some(cid) = plain_local(cond) {
                        if !borrowed.contains(&cid) {
                            if proved_asserts.contains(&cid) {
                                keep[si] = false;
                                stats.asserts_removed += 1;
                                changed = true;
                                continue;
                            }
                            if let Some(rf) = &preds[cid.index()] {
                                if let (Some(lr), Some(rr)) =
                                    (env[rf.lhs.index()], op_range(&env, &rf.rhs))
                                {
                                    if cmp_always_true(rf.op, lr, rr) {
                                        keep[si] = false;
                                        stats.asserts_removed += 1;
                                        changed = true;
                                        continue;
                                    }
                                }
                            }
                            proved_asserts.insert(cid);
                        }
                    }
                    let stmt_clone = f.blocks[bi].stmts[si].clone();
                    step_stmt(&stmt_clone, &bounds, &borrowed, &mut env, &mut preds, &mut rels);
                }
                Statement::Assign { place, rvalue, .. } => {
                    let li = place.local.index();
                    proved_asserts.remove(&place.local);
                    if place.is_plain_local() && !borrowed.contains(&place.local) {
                        if let Some(b) = bounds[li] {
                            if let Rvalue::BinaryOp { op, lhs, rhs } = rvalue {
                                let interval_ok = op_range(&env, lhs)
                                    .zip(op_range(&env, rhs))
                                    .and_then(|(lr, rr)| exact_checked_range(*op, lr, rr))
                                    .is_some_and(|ex| ex.fits_in(b));
                                let rel_ok = !interval_ok
                                    && rels_prove_no_overflow(&local_tys, &rels, *op, lhs, rhs);
                                if interval_ok || rel_ok {
                                    let new_op = match *op {
                                        BinOp::CheckedAdd => Some(BinOp::WrapAdd),
                                        BinOp::CheckedSub => Some(BinOp::WrapSub),
                                        BinOp::CheckedMul => Some(BinOp::WrapMul),
                                        _ => None,
                                    };
                                    if let Some(wop) = new_op {
                                        *op = wop;
                                        stats.checks_eliminated += 1;
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                    let stmt_clone = f.blocks[bi].stmts[si].clone();
                    step_stmt(&stmt_clone, &bounds, &borrowed, &mut env, &mut preds, &mut rels);
                }
                stmt => {
                    if !matches!(
                        stmt,
                        Statement::Nop { .. }
                            | Statement::Print { .. }
                            | Statement::WriteGlobal { .. }
                    ) {
                        proved_asserts.clear();
                    }
                    let stmt_clone = stmt.clone();
                    step_stmt(&stmt_clone, &bounds, &borrowed, &mut env, &mut preds, &mut rels);
                }
            }
        }
        if keep.iter().any(|&k| !k) {
            let mut idx = 0;
            f.blocks[bi].stmts.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
        }
    }
    changed
}

/// Identifies a canonical single-header, single-preheader loop with a pure
/// latch `header -> body -> header` and lifts loop-invariant `Assert`s that
/// appear at the very front of `header` (before any side effect, trap, or
/// mutation) into `preheader`.
///
/// Soundness: because `header` executes at least once on every entry from
/// `preheader` and no effect/trap precedes the hoisted assertion, moving it
/// across `preheader -> header` preserves exact trap behavior and trap order.
fn hoist_header_asserts(f: &mut Function, stats: &mut BoundsHoistStats) -> bool {
    if !f.call_cleanup.is_empty() || !f.trap_cleanup.is_empty() {
        return false;
    }
    let borrowed = borrowed_locals(f);
    let mut preds: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for bb in &f.blocks {
        for s in bb.terminator.successors() {
            preds.entry(s).or_default().push(bb.id);
        }
    }
    let mut reachable = vec![false; f.blocks.len()];
    let mut rwork = vec![f.entry_block];
    while let Some(b) = rwork.pop() {
        if b.index() < f.blocks.len() && !reachable[b.index()] {
            reachable[b.index()] = true;
            rwork.extend(f.blocks[b.index()].terminator.successors());
        }
    }
    let mut changed = false;
    for hi in 0..f.blocks.len() {
        let header = f.blocks[hi].id;
        if header == f.entry_block || !reachable[hi] {
            continue;
        }
        let Some(hpreds) = preds.get(&header) else {
            continue;
        };
        if hpreds.len() != 2 {
            continue;
        }
        let (pre, latch) = if hpreds[0].index() < hi && hpreds[1].index() >= hi {
            (hpreds[0], hpreds[1])
        } else if hpreds[1].index() < hi && hpreds[0].index() >= hi {
            (hpreds[1], hpreds[0])
        } else {
            continue;
        };
        if !reachable[pre.index()]
            || !reachable[latch.index()]
            || !matches!(f.blocks[pre.index()].terminator, Terminator::Goto(t) if t == header)
        {
            continue;
        }
        // Reject if loop blocks aren't strictly bounded to [hi..=latch.index()] or
        // latch escapes to a target other than header.
        if latch.index() >= f.blocks.len() {
            continue;
        }
        let mut loop_closed = true;
        for (bi, bb) in f.blocks.iter().enumerate().take(latch.index() + 1).skip(hi) {
            for s in bb.terminator.successors() {
                let bad_latch = bi == latch.index() && s != header;
                let bad_mid =
                    bi != hi && bi != latch.index() && (s.index() < hi || s.index() > latch.index());
                if bad_latch || bad_mid {
                    loop_closed = false;
                }
            }
        }
        if !loop_closed {
            continue;
        }
        // Only hoist if no local read by the assert is written inside the loop.
        let mut written = BTreeSet::new();
        for bb in f.blocks.iter().take(latch.index().min(f.blocks.len() - 1) + 1).skip(hi) {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { place, .. } => {
                        written.insert(place.local);
                    }
                    Statement::Swap { a, b, .. } => {
                        written.insert(a.local);
                        written.insert(b.local);
                    }
                    Statement::CapabilityCall { dst: Some(p), .. }
                    | Statement::TableRemove { dst: Some(p), .. }
                    | Statement::TableSwapRemove { dst: Some(p), .. }
                    | Statement::TableTake { dst: p, .. }
                    | Statement::ColumnsPop { dst: Some(p), .. }
                    | Statement::ColumnsRemove { dst: Some(p), .. }
                    | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                    | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                        written.insert(p.local);
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
                written.insert(p.local);
            }
        }
        let mut hoisted = Vec::new();
        let mut keep = vec![true; f.blocks[hi].stmts.len()];
        for (si, stmt) in f.blocks[hi].stmts.iter().enumerate() {
            match stmt {
                Statement::Assert { cond, .. } => {
                    let inv = match cond {
                        Operand::Const(_) => true,
                        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                            !written.contains(&p.local) && !borrowed.contains(&p.local)
                        }
                        _ => false,
                    };
                    if inv {
                        hoisted.push(stmt.clone());
                        keep[si] = false;
                        stats.asserts_hoisted += 1;
                        changed = true;
                    } else {
                        break;
                    }
                }
                Statement::Nop { .. } => {}
                _ => break,
            }
        }
        if !hoisted.is_empty() {
            let mut idx = 0;
            f.blocks[hi].stmts.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
            f.blocks[pre.index()].stmts.extend(hoisted);
        }
    }
    changed
}

/// Matches either `dst = op(lhs, rhs)` directly or the lowered 2-statement
/// `tmp = op(lhs, rhs); dst = Copy|Move(tmp);` pattern and returns
/// `(op_stmt_idx, dst_local, lhs_local, op, rhs, consumed_next)`.
fn match_assign_binop(
    stmts: &[Statement],
    si: usize,
) -> Option<(usize, LocalId, LocalId, BinOp, &Operand, bool)> {
    let Statement::Assign {
        place,
        rvalue: Rvalue::BinaryOp { op, lhs, rhs },
        ..
    } = &stmts[si]
    else {
        return None;
    };
    if !place.is_plain_local() {
        return None;
    }
    let lhs_l = plain_local(lhs)?;
    if let Some(Statement::Assign {
        place: copy_dst,
        rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
        ..
    }) = stmts.get(si + 1)
    {
        if copy_dst.is_plain_local()
            && src.is_plain_local()
            && src.local == place.local
            && src.local != copy_dst.local
        {
            return Some((si, copy_dst.local, lhs_l, *op, rhs, true));
        }
    }
    Some((si, place.local, lhs_l, *op, rhs, false))
}

fn stmt_is_pure_loop_dag(
    f: &Function,
    stmt: &Statement,
    masked_shifts: &HashMap<LocalId, i128>,
) -> bool {
    match stmt {
        Statement::Assign { place, rvalue, .. } if place.is_plain_local() => match rvalue {
            Rvalue::Use(Operand::Const(_) | Operand::Copy(_) | Operand::Move(_)) => match rvalue {
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) => p.is_plain_local(),
                _ => true,
            },
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let ops_ok = matches!(lhs, Operand::Const(_)) || plain_local(lhs).is_some();
                let ops_ok = ops_ok && (matches!(rhs, Operand::Const(_)) || plain_local(rhs).is_some());
                let safe_shift = if matches!(op, BinOp::Shl | BinOp::Shr) {
                    let bits = match f.locals[place.local.index()].ty {
                        Type::I64 | Type::U64 => 64i128,
                        _ => 32i128,
                    };
                    match rhs {
                        Operand::Const(c) => const_i128(c).is_some_and(|v| v >= 0 && v < bits),
                        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                            masked_shifts.get(&p.local).is_some_and(|&m| m >= 0 && m < bits)
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                ops_ok
                    && (is_rel_cmp(*op)
                        || *op == BinOp::CheckedAdd
                        || safe_shift
                        || !crate::ops::binop_spec(*op).effects.may_trap)
            }
            Rvalue::UnaryOp { op, operand } => {
                (matches!(operand, Operand::Const(_)) || plain_local(operand).is_some())
                    && !crate::ops::unop_spec(*op).effects.may_trap
            }
            Rvalue::Cast { kind, operand } => {
                (matches!(operand, Operand::Const(_)) || plain_local(operand).is_some())
                    && !crate::ops::cast_spec(*kind).effects.may_trap
            }
            _ => false,
        },
        Statement::Nop { .. } => true,
        _ => false,
    }
}

mod versioning;
use versioning::version_counting_loops;

pub(crate) fn run_intervals_and_induction(module: &mut Module) -> BoundsHoistStats {
    let mut stats = BoundsHoistStats::default();
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() || f.blocks.is_empty() {
            continue;
        }
        eliminate_intervals_and_induction(f, &mut stats);
    }
    stats
}

pub(crate) fn run_hoist_header_asserts(module: &mut Module) -> BoundsHoistStats {
    let mut stats = BoundsHoistStats::default();
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() || f.blocks.is_empty() {
            continue;
        }
        hoist_header_asserts(f, &mut stats);
    }
    stats
}

pub(crate) fn run_version_counting_loops(module: &mut Module) -> BoundsHoistStats {
    let mut stats = BoundsHoistStats::default();
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() || f.blocks.is_empty() {
            continue;
        }
        if version_counting_loops(f, &mut stats) {
            eliminate_intervals_and_induction(f, &mut stats);
        }
    }
    stats
}

pub fn run(module: &mut Module, enable_loop_versioning: bool) -> BoundsHoistStats {
    let mut stats = BoundsHoistStats::default();
    for f in &mut module.functions {
        if f.intrinsic.is_some() || f.extern_c.is_some() || f.blocks.is_empty() {
            continue;
        }
        eliminate_intervals_and_induction(f, &mut stats);
        hoist_header_asserts(f, &mut stats);
        if enable_loop_versioning && version_counting_loops(f, &mut stats) {
            // Re-run induction check removal inside the newly cloned blocks if applicable.
            eliminate_intervals_and_induction(f, &mut stats);
        }
    }
    stats
}
