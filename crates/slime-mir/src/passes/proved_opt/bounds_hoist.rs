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

#[derive(Clone)]
struct AccCandidate {
    block: BlockId,
    stmt_idx: usize,
    local: LocalId,
    ty: Type,
    step: u64,
}

/// Versions pure single-header counting loops (`i < limit`, `i += 1`, supporting
/// both single-block latches and acyclic multi-block bodies, and both direct
/// `x = x + k` and lowered `tmp = x + k; x = Copy(tmp)`) where tracked
/// accumulators perform `acc = CheckedAdd(acc, const_step)` with `const_step > 0`
/// (and `step == 1` when signed `i32`/`i64` or conditional). Emits an exact
/// preheader overflow guard jumping to a cloned fast loop using `WrapAdd`,
/// leaving the original checked loop untouched on guard failure.
fn version_counting_loops(f: &mut Function, stats: &mut BoundsHoistStats) -> bool {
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
    let nblocks = f.blocks.len();
    for hi in 0..nblocks {
        let header = f.blocks[hi].id;
        let Some(hpreds) = preds.get(&header) else {
            continue;
        };
        if hpreds.len() != 2 {
            continue;
        }
        let (pre, latch) = if hpreds[0].index() < hi && hpreds[1].index() > hi {
            (hpreds[0], hpreds[1])
        } else if hpreds[1].index() < hi && hpreds[0].index() > hi {
            (hpreds[1], hpreds[0])
        } else {
            continue;
        };
        if !matches!(f.blocks[pre.index()].terminator, Terminator::Goto(t) if t == header) {
            continue;
        }
        if !matches!(f.blocks[latch.index()].terminator, Terminator::Goto(t) if t == header) {
            continue;
        }
        let Terminator::Branch {
            cond,
            then_block,
            else_block,
            span,
        } = f.blocks[header.index()].terminator.clone()
        else {
            continue;
        };
        if else_block == header || then_block == header || then_block == else_block {
            continue;
        }
        let Some(cid) = plain_local(&cond) else {
            continue;
        };
        let Some((idx_l, lim_l)) = f.blocks[header.index()].stmts.iter().rev().find_map(|s| {
            match s {
                Statement::Assign {
                    place,
                    rvalue:
                        Rvalue::BinaryOp {
                            op: BinOp::Lt,
                            lhs,
                            rhs,
                        },
                    ..
                } if place.is_plain_local() && place.local == cid => {
                    Some((plain_local(lhs)?, plain_local(rhs)?))
                }
                _ => None,
            }
        }) else {
            continue;
        };
        if borrowed.contains(&idx_l) || borrowed.contains(&lim_l) {
            continue;
        }
        let idx_ty = f.locals[idx_l.index()].ty.clone();
        if idx_ty != f.locals[lim_l.index()].ty || !matches!(idx_ty, Type::U64 | Type::U32) {
            continue;
        }
        let header_pure = f.blocks[header.index()].stmts.iter().all(|s| match s {
            Statement::Assign { rvalue: Rvalue::BinaryOp { op, .. }, .. } => is_rel_cmp(*op),
            Statement::Nop { .. } => true,
            _ => false,
        });
        if !header_pure {
            continue;
        }

        // Discover closed acyclic body region reachable from `then_block` without passing `header`.
        let mut body_set: BTreeSet<BlockId> = BTreeSet::new();
        let mut work = vec![then_block];
        let mut region_ok = true;
        while let Some(bid) = work.pop() {
            if bid == header {
                continue;
            }
            if bid == else_block || bid == pre || bid.index() >= nblocks {
                region_ok = false;
                break;
            }
            if !body_set.insert(bid) {
                continue;
            }
            match &f.blocks[bid.index()].terminator {
                Terminator::Goto(t) => work.push(*t),
                Terminator::Branch { then_block: tb, else_block: eb, .. } => {
                    work.push(*tb);
                    work.push(*eb);
                }
                _ => {
                    region_ok = false;
                    break;
                }
            }
        }
        if !region_ok || !body_set.contains(&latch) {
            continue;
        }
        // Reject external entries into body blocks or internal cycles.
        for &bid in &body_set {
            for &p in preds.get(&bid).map(Vec::as_slice).unwrap_or(&[]) {
                if p != header && !body_set.contains(&p) {
                    region_ok = false;
                    break;
                }
            }
            if !region_ok {
                break;
            }
        }
        if !region_ok {
            continue;
        }
        // Topological sort of `body_set` (proves body is acyclic).
        let mut indeg: HashMap<BlockId, usize> = body_set.iter().map(|&b| (b, 0usize)).collect();
        for &bid in &body_set {
            for s in f.blocks[bid.index()].terminator.successors() {
                if body_set.contains(&s) {
                    *indeg.entry(s).or_insert(0) += 1;
                }
            }
        }
        let mut topo = Vec::with_capacity(body_set.len());
        let mut ready: Vec<BlockId> = indeg
            .iter()
            .filter_map(|(&b, &d)| (d == 0).then_some(b))
            .collect();
        while let Some(b) = ready.pop() {
            topo.push(b);
            for s in f.blocks[b.index()].terminator.successors() {
                if let Some(d) = indeg.get_mut(&s) {
                    *d -= 1;
                    if *d == 0 {
                        ready.push(s);
                    }
                }
            }
        }
        if topo.len() != body_set.len() {
            continue;
        }
        // Verify every body block contains only pure scalar DAG ops and find `idx_l` + `acc` updates.
        let mut body_ok = true;
        let mut idx_inc_blocks = Vec::new();
        let mut idx_write_count = 0usize;
        let mut lim_written = false;
        let mut candidates: Vec<AccCandidate> = Vec::new();
        let mut other_checked_add = false;
        let mut writes_per_local: HashMap<LocalId, usize> = HashMap::new();
        let mut checked_add_locs: BTreeSet<(BlockId, usize)> = BTreeSet::new();
        let mut tmp_locals: BTreeSet<LocalId> = BTreeSet::new();

        for &bid in &topo {
            let stmts = &f.blocks[bid.index()].stmts;
            let mut masked_shifts: HashMap<LocalId, i128> = HashMap::new();
            let mut si = 0usize;
            while si < stmts.len() {
                let stmt = &stmts[si];
                if !stmt_is_pure_loop_dag(f, stmt, &masked_shifts) {
                    body_ok = false;
                    break;
                }
                if let Statement::Assign {
                    place,
                    rvalue: Rvalue::BinaryOp { op: BinOp::BitAnd, rhs: Operand::Const(c), .. },
                    ..
                } = stmt
                {
                    if place.is_plain_local() {
                        if place.local == lim_l {
                            lim_written = true;
                        }
                        if place.local == idx_l {
                            idx_write_count += 1;
                            body_ok = false;
                            break;
                        }
                        *writes_per_local.entry(place.local).or_insert(0) += 1;
                        if let Some(m) = const_i128(c).filter(|v| (0..=63).contains(v)) {
                            masked_shifts.insert(place.local, m);
                        } else {
                            masked_shifts.remove(&place.local);
                        }
                    }
                    si += 1;
                    continue;
                }
                if let Some((op_si, dst_l, lhs_l, op, rhs, consumed_next)) =
                    match_assign_binop(stmts, si)
                {
                    if consumed_next {
                        if !stmt_is_pure_loop_dag(f, &stmts[si + 1], &masked_shifts) {
                            body_ok = false;
                            break;
                        }
                        if let Statement::Assign { place: op_place, .. } = &stmts[op_si] {
                            let tmp_l = op_place.local;
                            if tmp_l == lim_l {
                                lim_written = true;
                            }
                            if tmp_l == idx_l {
                                idx_write_count += 1;
                                body_ok = false;
                                break;
                            }
                            *writes_per_local.entry(tmp_l).or_insert(0) += 1;
                            tmp_locals.insert(tmp_l);
                            masked_shifts.remove(&tmp_l);
                        }
                    }
                    if op == BinOp::BitAnd {
                        if let Operand::Const(c) = rhs {
                            if let Some(m) = const_i128(c).filter(|v| (0..=63).contains(v)) {
                                masked_shifts.insert(dst_l, m);
                                if consumed_next {
                                    if let Statement::Assign { place, .. } = &stmts[op_si] {
                                        masked_shifts.insert(place.local, m);
                                    }
                                }
                            } else {
                                masked_shifts.remove(&dst_l);
                            }
                        } else {
                            masked_shifts.remove(&dst_l);
                        }
                    } else {
                        masked_shifts.remove(&dst_l);
                    }
                    if dst_l == lim_l || (consumed_next && match &stmts[op_si] {
                        Statement::Assign { place, .. } => place.local == lim_l,
                        _ => false,
                    }) {
                        lim_written = true;
                    }
                    let c_val = match rhs {
                        Operand::Const(c) => const_i128(c),
                        _ => None,
                    };
                    if dst_l == idx_l {
                        idx_write_count += 1;
                        if lhs_l == idx_l
                            && matches!(op, BinOp::WrapAdd | BinOp::CheckedAdd)
                            && c_val == Some(1)
                            && !borrowed.contains(&dst_l)
                        {
                            idx_inc_blocks.push((bid, op_si));
                        } else {
                            body_ok = false;
                            break;
                        }
                    } else if op == BinOp::CheckedAdd {
                        let aty = f.locals[dst_l.index()].ty.clone();
                        let same_width_unsigned = aty == idx_ty;
                        let step_opt = c_val.and_then(|v| {
                            if v <= 0 {
                                return None;
                            }
                            if same_width_unsigned && v <= u64::MAX as i128 {
                                Some(v as u64)
                            } else if matches!(aty, Type::I64 | Type::I32 | Type::U32) && v == 1 {
                                Some(1u64)
                            } else {
                                None
                            }
                        });
                        if lhs_l == dst_l && !borrowed.contains(&dst_l) {
                            if let Some(step) = step_opt {
                                candidates.push(AccCandidate {
                                    block: bid,
                                    stmt_idx: op_si,
                                    local: dst_l,
                                    ty: aty,
                                    step,
                                });
                                checked_add_locs.insert((bid, op_si));
                            } else {
                                other_checked_add = true;
                            }
                        } else {
                            other_checked_add = true;
                        }
                    }
                    *writes_per_local.entry(dst_l).or_insert(0) += 1;
                    si += if consumed_next { 2 } else { 1 };
                    continue;
                }
                if let Statement::Assign { place, .. } = stmt {
                    masked_shifts.remove(&place.local);
                    if place.local == lim_l {
                        lim_written = true;
                    }
                    if place.local == idx_l {
                        idx_write_count += 1;
                        body_ok = false;
                        break;
                    }
                    *writes_per_local.entry(place.local).or_insert(0) += 1;
                }
                si += 1;
            }
            if !body_ok {
                break;
            }
        }
        if !body_ok
            || lim_written
            || other_checked_add
            || idx_write_count != 1
            || idx_inc_blocks.len() != 1
            || idx_inc_blocks[0].0 != latch
            || candidates.is_empty()
        {
            continue;
        }
        // Keep only accumulators written exactly once in the entire loop body
        // (and never via any non-candidate statement), so every iteration adds
        // at most `cand.step` (provable without needing path-sensitive sums).
        let acc_updates: Vec<AccCandidate> = candidates
            .into_iter()
            .filter(|c| {
                writes_per_local.get(&c.local).copied() == Some(1)
                    && !tmp_locals.contains(&c.local)
            })
            .collect();
        if acc_updates.is_empty() || acc_updates.len() != checked_add_locs.len() {
            continue;
        }
        // Also ensure no `tmp` of a 2-statement update leaks out of `body_set` or
        // is mutated; `writes_per_local` + `match_assign_binop` already keep it local.
        // Emit preheader guards in exact integer arithmetic (zero overflow):
        //   if idx < lim:
        //     iters = lim - idx
        //     for each acc (step k):
        //       if signed: require acc >= 0, cast acc_u = acc as uN
        //       cap = (MAX_u - acc_u) / k
        //       require iters <= cap
        let mk_idx_const = |v: u64| -> Operand {
            Operand::Const(if idx_ty == Type::U64 {
                ConstValue::U64(v)
            } else {
                ConstValue::U32(v as u32)
            })
        };

        let mut block_map: HashMap<BlockId, BlockId> = HashMap::new();
        let fast_header = f.add_block();
        block_map.insert(header, fast_header);
        for &bid in &topo {
            block_map.insert(bid, f.add_block());
        }

        let mut guard_bb = pre;
        let g_has = LocalId(f.locals.len() as u32);
        f.locals.push(LocalDecl {
            id: g_has,
            is_temporary: true,
            name: format!("__v02_has_{}", header.0),
            ty: Type::Bool,
            mutable: false,
            span,
        });
        let g_iters = LocalId(f.locals.len() as u32);
        f.locals.push(LocalDecl {
            id: g_iters,
            is_temporary: true,
            name: format!("__v02_iters_{}", header.0),
            ty: idx_ty.clone(),
            mutable: false,
            span,
        });

        let check_has_bb = f.add_block();
        let check_ok_bb = f.add_block();
        f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
            place: Place::local(g_has),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::Lt,
                lhs: Operand::copy_local(idx_l),
                rhs: Operand::copy_local(lim_l),
            },
            span,
        });
        f.blocks[guard_bb.index()].terminator = Terminator::Branch {
            cond: Operand::copy_local(g_has),
            then_block: check_has_bb,
            else_block: header,
            span,
        };
        f.blocks[check_has_bb.index()].stmts.push(Statement::Assign {
            place: Place::local(g_iters),
            rvalue: Rvalue::BinaryOp {
                op: BinOp::WrapSub,
                lhs: Operand::copy_local(lim_l),
                rhs: Operand::copy_local(idx_l),
            },
            span,
        });
        guard_bb = check_has_bb;

        for (ui, acc) in acc_updates.iter().enumerate() {
            let next_bb = if ui + 1 == acc_updates.len() {
                check_ok_bb
            } else {
                f.add_block()
            };
            let is_signed = matches!(acc.ty, Type::I64 | Type::I32);
            let acc_u_local = if is_signed {
                let g_nn = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_nn,
                    is_temporary: true,
                    name: format!("__v02_nn_{}_{ui}", header.0),
                    ty: Type::Bool,
                    mutable: false,
                    span,
                });
                let zero = if acc.ty == Type::I64 {
                    ConstValue::I64(0)
                } else {
                    ConstValue::I32(0)
                };
                let nn_bb = f.add_block();
                let bb_mut = &mut f.blocks[guard_bb.index()];
                bb_mut.stmts.push(Statement::Assign {
                    place: Place::local(g_nn),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Ge,
                        lhs: Operand::copy_local(acc.local),
                        rhs: Operand::Const(zero),
                    },
                    span,
                });
                bb_mut.terminator = Terminator::Branch {
                    cond: Operand::copy_local(g_nn),
                    then_block: nn_bb,
                    else_block: header,
                    span,
                };
                guard_bb = nn_bb;

                let cast_ty = if acc.ty == Type::I64 {
                    Type::U64
                } else {
                    Type::U32
                };
                let cast_kind = if acc.ty == Type::I64 {
                    CastKind::I64ToU64Wrap
                } else {
                    CastKind::I32ToU32Wrap
                };
                let g_cast = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_cast,
                    is_temporary: true,
                    name: format!("__v02_au_{}_{ui}", header.0),
                    ty: cast_ty.clone(),
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_cast),
                    rvalue: Rvalue::Cast {
                        kind: cast_kind,
                        operand: Operand::copy_local(acc.local),
                    },
                    span,
                });
                if cast_ty != idx_ty {
                    // `u32` widened into `u64` (`idx_ty == U64`).
                    if idx_ty == Type::U64 && cast_ty == Type::U32 {
                        let g_w = LocalId(f.locals.len() as u32);
                        f.locals.push(LocalDecl {
                            id: g_w,
                            is_temporary: true,
                            name: format!("__v02_aw_{}_{ui}", header.0),
                            ty: Type::U64,
                            mutable: false,
                            span,
                        });
                        f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                            place: Place::local(g_w),
                            rvalue: Rvalue::Cast {
                                kind: CastKind::U32ToU64,
                                operand: Operand::copy_local(g_cast),
                            },
                            span,
                        });
                        g_w
                    } else {
                        // `i64` acc with `u32` idx: widen `iters` below via `max_u`.
                        g_cast
                    }
                } else {
                    g_cast
                }
            } else if acc.ty == Type::U32 && idx_ty == Type::U64 {
                let g_w = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_w,
                    is_temporary: true,
                    name: format!("__v02_aw_{}_{ui}", header.0),
                    ty: Type::U64,
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_w),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::U32ToU64,
                        operand: Operand::copy_local(acc.local),
                    },
                    span,
                });
                g_w
            } else {
                acc.local
            };

            let acc_u_ty = f.locals[acc_u_local.index()].ty.clone();
            let iters_cmp_local = if idx_ty == Type::U32 && acc_u_ty == Type::U64 {
                let g_iw = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_iw,
                    is_temporary: true,
                    name: format!("__v02_iw_{}_{ui}", header.0),
                    ty: Type::U64,
                    mutable: false,
                    span,
                });
                f.blocks[guard_bb.index()].stmts.push(Statement::Assign {
                    place: Place::local(g_iw),
                    rvalue: Rvalue::Cast {
                        kind: CastKind::U32ToU64,
                        operand: Operand::copy_local(g_iters),
                    },
                    span,
                });
                g_iw
            } else {
                g_iters
            };
            let max_u_val: u64 = match acc.ty {
                Type::U64 => u64::MAX,
                Type::U32 => u32::MAX as u64,
                Type::I64 => i64::MAX as u64,
                Type::I32 => i32::MAX as u64,
                _ => continue,
            };
            let max_const = if acc_u_ty == Type::U64 {
                Operand::Const(ConstValue::U64(max_u_val))
            } else {
                Operand::Const(ConstValue::U32(max_u_val as u32))
            };
            let g_room = LocalId(f.locals.len() as u32);
            f.locals.push(LocalDecl {
                id: g_room,
                is_temporary: true,
                name: format!("__v02_room_{}_{ui}", header.0),
                ty: acc_u_ty.clone(),
                mutable: false,
                span,
            });
            let cap_local = if acc.step == 1 {
                g_room
            } else {
                let g_cap = LocalId(f.locals.len() as u32);
                f.locals.push(LocalDecl {
                    id: g_cap,
                    is_temporary: true,
                    name: format!("__v02_cap_{}_{ui}", header.0),
                    ty: acc_u_ty.clone(),
                    mutable: false,
                    span,
                });
                g_cap
            };
            let g_ok = LocalId(f.locals.len() as u32);
            f.locals.push(LocalDecl {
                id: g_ok,
                is_temporary: true,
                name: format!("__v02_ok_{}_{ui}", header.0),
                ty: Type::Bool,
                mutable: false,
                span,
            });
            let bb_mut = &mut f.blocks[guard_bb.index()];
            bb_mut.stmts.push(Statement::Assign {
                place: Place::local(g_room),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::WrapSub,
                    lhs: max_const,
                    rhs: Operand::copy_local(acc_u_local),
                },
                span,
            });
            if acc.step != 1 {
                bb_mut.stmts.push(Statement::Assign {
                    place: Place::local(cap_local),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::CheckedDiv,
                        lhs: Operand::copy_local(g_room),
                        rhs: mk_idx_const(acc.step),
                    },
                    span,
                });
            }
            bb_mut.stmts.push(Statement::Assign {
                place: Place::local(g_ok),
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Le,
                    lhs: Operand::copy_local(iters_cmp_local),
                    rhs: Operand::copy_local(cap_local),
                },
                span,
            });
            bb_mut.terminator = Terminator::Branch {
                cond: Operand::copy_local(g_ok),
                then_block: next_bb,
                else_block: header,
                span,
            };
            guard_bb = next_bb;
        }
        f.blocks[check_ok_bb.index()].terminator = Terminator::Goto(fast_header);

        // Clone header and body DAG with remapped block IDs; rewrite proved CheckedAdds -> WrapAdd.
        let remap = |bid: BlockId| block_map.get(&bid).copied().unwrap_or(bid);
        let header_stmts = f.blocks[header.index()].stmts.clone();
        f.blocks[fast_header.index()].stmts = header_stmts;
        f.blocks[fast_header.index()].terminator = Terminator::Branch {
            cond: Operand::copy_local(cid),
            then_block: remap(then_block),
            else_block,
            span,
        };
        let mut rewrite_set: BTreeSet<(BlockId, usize)> = acc_updates
            .iter()
            .map(|c| (c.block, c.stmt_idx))
            .collect();
        rewrite_set.insert(idx_inc_blocks[0]);
        for &bid in &topo {
            let mut stmts = f.blocks[bid.index()].stmts.clone();
            for (si, stmt) in stmts.iter_mut().enumerate() {
                if rewrite_set.contains(&(bid, si)) {
                    if let Statement::Assign {
                        rvalue: Rvalue::BinaryOp { op, .. },
                        ..
                    } = stmt
                    {
                        if *op == BinOp::CheckedAdd {
                            *op = BinOp::WrapAdd;
                        }
                    }
                }
            }
            let term = match f.blocks[bid.index()].terminator.clone() {
                Terminator::Goto(t) => Terminator::Goto(remap(t)),
                Terminator::Branch {
                    cond,
                    then_block: tb,
                    else_block: eb,
                    span,
                } => Terminator::Branch {
                    cond,
                    then_block: remap(tb),
                    else_block: remap(eb),
                    span,
                },
                other => other,
            };
            let dst_bid = remap(bid);
            f.blocks[dst_bid.index()].stmts = stmts;
            f.blocks[dst_bid.index()].terminator = term;
        }

        stats.loops_versioned += 1;
        stats.checks_eliminated += acc_updates.len();
        return true;
    }
    false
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
