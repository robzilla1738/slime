//! Sound overflow-check elision via forward interval analysis and
//! entry-guarded pure counting-loop specialization.
//!
//! Safety invariant: a `CheckedAdd` / `CheckedSub` / `CheckedMul` is rewritten to
//! its wrapping counterpart only when exact `i128` bounds (or an explicit
//! non-overflowing preheader entry guard on a cloned fast loop) prove that the
//! operation cannot overflow for any execution reaching that instruction.
//! Whenever a guard fails, execution takes the unmodified checked slow loop,
//! preserving identical trap behavior and trap order on every input.

use std::collections::{BTreeSet, HashMap, VecDeque};

use slime_mir::{
    BinOp, BlockId, ConstValue, Function, LocalId, Operand, Place, Rvalue, Statement, Terminator,
    Type,
};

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

fn const_i128(c: &ConstValue) -> Option<(i128, Type)> {
    match *c {
        ConstValue::I32(v) => Some((v as i128, Type::I32)),
        ConstValue::U32(v) => Some((v as i128, Type::U32)),
        ConstValue::I64(v) => Some((v as i128, Type::I64)),
        ConstValue::U64(v) => Some((v as i128, Type::U64)),
        _ => None,
    }
}

fn make_const(ty: &Type, v: i128) -> Option<ConstValue> {
    match ty {
        Type::I32 => i32::try_from(v).ok().map(ConstValue::I32),
        Type::U32 => u32::try_from(v).ok().map(ConstValue::U32),
        Type::I64 => i64::try_from(v).ok().map(ConstValue::I64),
        Type::U64 => u64::try_from(v).ok().map(ConstValue::U64),
        _ => None,
    }
}

fn op_range(env: &[Option<Range>], op: &Operand) -> Option<Range> {
    match op {
        Operand::Const(c) => const_i128(c).map(|(v, _)| Range::exact(v)),
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => env[p.local.index()],
        _ => None,
    }
}

fn eval_binop_range(op: BinOp, lhs: Range, rhs: Range, bounds: Range) -> Option<Range> {
    let raw = match op {
        BinOp::CheckedAdd => Range {
            lo: lhs.lo.checked_add(rhs.lo)?,
            hi: lhs.hi.checked_add(rhs.hi)?,
        },
        BinOp::CheckedSub => Range {
            lo: lhs.lo.checked_sub(rhs.hi)?,
            hi: lhs.hi.checked_sub(rhs.lo)?,
        },
        BinOp::CheckedMul => {
            let p0 = lhs.lo.checked_mul(rhs.lo)?;
            let p1 = lhs.lo.checked_mul(rhs.hi)?;
            let p2 = lhs.hi.checked_mul(rhs.lo)?;
            let p3 = lhs.hi.checked_mul(rhs.hi)?;
            Range {
                lo: p0.min(p1).min(p2).min(p3),
                hi: p0.max(p1).max(p2).max(p3),
            }
        }
        BinOp::BitAnd => {
            if rhs.lo == rhs.hi && rhs.lo >= 0 {
                Range { lo: 0, hi: rhs.hi }
            } else if lhs.lo == lhs.hi && lhs.lo >= 0 {
                Range { lo: 0, hi: lhs.hi }
            } else {
                bounds
            }
        }
        BinOp::CheckedRem => {
            if rhs.lo == rhs.hi && rhs.lo > 0 {
                let d = rhs.lo;
                if lhs.lo >= 0 {
                    Range { lo: 0, hi: d - 1 }
                } else {
                    Range { lo: -(d - 1), hi: d - 1 }
                }
            } else {
                bounds
            }
        }
        _ => bounds,
    };
    Some(raw.intersect(bounds))
}

fn is_plain_copy_or_move(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    }
}

fn is_const_val(op: &Operand, want: i128) -> bool {
    matches!(op, Operand::Const(c) if const_i128(c).is_some_and(|(v, _)| v == want))
}

/// Forward interval fixed-point pass: rewrites statically proved
/// `CheckedAdd` / `CheckedSub` / `CheckedMul` to `WrapAdd` / `WrapSub` / `WrapMul`.
fn elide_proven_intervals(f: &mut Function) -> bool {
    let nblocks = f.blocks.len();
    let nlocals = f.locals.len();
    let bounds: Vec<Option<Range>> = f.locals.iter().map(|l| Range::for_type(&l.ty)).collect();
    let mut borrowed = vec![false; nlocals];
    for bb in &f.blocks {
        for s in &bb.stmts {
            if let Statement::Assign { rvalue: Rvalue::Borrow { place, .. }, .. } = s {
                borrowed[place.local.index()] = true;
            }
        }
    }

    let mut in_envs: Vec<Option<Vec<Option<Range>>>> = vec![None; nblocks];
    let mut visits = vec![0u32; nblocks];
    in_envs[f.entry_block.index()] = Some(bounds.clone());
    let mut queue = VecDeque::new();
    queue.push_back(f.entry_block);

    let mut preds_cmp: Vec<Option<(LocalId, BinOp, Operand)>> = vec![None; nlocals];
    let invalidate_local =
        |li: usize,
         bounds: &[Option<Range>],
         env: &mut [Option<Range>],
         preds: &mut [Option<(LocalId, BinOp, Operand)>]| {
            if bounds[li].is_some() {
                env[li] = bounds[li];
            }
            preds[li] = None;
            let lid = LocalId(li as u32);
            for slot in preds.iter_mut() {
                let uses_lid = matches!(
                    slot,
                    Some((xl, _, rhs)) if *xl == lid || is_plain_copy_or_move(rhs) == Some(lid)
                );
                if uses_lid {
                    *slot = None;
                }
            }
        };
    while let Some(bid) = queue.pop_front() {
        let Some(mut env) = in_envs[bid.index()].clone() else {
            continue;
        };
        visits[bid.index()] += 1;
        preds_cmp.fill(None);
        let bb = &f.blocks[bid.index()];
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if !place.is_plain_local() {
                        invalidate_local(place.local.index(), &bounds, &mut env, &mut preds_cmp);
                        continue;
                    }
                    let li = place.local.index();
                    // Clear any stale predicate for `li` and any predicate referencing `li`
                    // before recording a fresh comparison on this assignment.
                    let saved_cmp = if bounds[li].is_none() && !borrowed[li] {
                        if let Rvalue::BinaryOp { op, lhs, rhs } = rvalue {
                            if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                                is_plain_copy_or_move(lhs)
                                    .filter(|xl| {
                                        xl.index() != li
                                            && !borrowed[xl.index()]
                                            && is_plain_copy_or_move(rhs).is_none_or(|rl| {
                                                rl.index() != li && !borrowed[rl.index()]
                                            })
                                    })
                                    .map(|xl| (xl, *op, rhs.clone()))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if borrowed[li] {
                        invalidate_local(li, &bounds, &mut env, &mut preds_cmp);
                        continue;
                    }
                    let Some(b) = bounds[li] else {
                        invalidate_local(li, &bounds, &mut env, &mut preds_cmp);
                        preds_cmp[li] = saved_cmp;
                        continue;
                    };
                    let next = match rvalue {
                        Rvalue::Use(op) => op_range(&env, op).map(|r| r.intersect(b)).unwrap_or(b),
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            match (op_range(&env, lhs), op_range(&env, rhs)) {
                                (Some(lr), Some(rr)) => eval_binop_range(*op, lr, rr, b).unwrap_or(b),
                                _ => b,
                            }
                        }
                        _ => b,
                    };
                    invalidate_local(li, &bounds, &mut env, &mut preds_cmp);
                    env[li] = Some(next);
                }
                Statement::Swap { a, b, .. } => {
                    invalidate_local(a.local.index(), &bounds, &mut env, &mut preds_cmp);
                    invalidate_local(b.local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::TableRemove { table, dst, .. }
                | Statement::TableSwapRemove { table, dst, .. } => {
                    invalidate_local(table.local.index(), &bounds, &mut env, &mut preds_cmp);
                    if let Some(d) = dst {
                        invalidate_local(d.local.index(), &bounds, &mut env, &mut preds_cmp);
                    }
                }
                Statement::TableTake { table, dst, .. } => {
                    invalidate_local(table.local.index(), &bounds, &mut env, &mut preds_cmp);
                    invalidate_local(dst.local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::ColumnsPop { columns, dst, .. }
                | Statement::ColumnsRemove { columns, dst, .. }
                | Statement::ColumnsSwapRemove { columns, dst, .. } => {
                    invalidate_local(columns.local.index(), &bounds, &mut env, &mut preds_cmp);
                    if let Some(d) = dst {
                        invalidate_local(d.local.index(), &bounds, &mut env, &mut preds_cmp);
                    }
                }
                Statement::ColumnsWithAt { columns, dst, .. } => {
                    invalidate_local(columns.local.index(), &bounds, &mut env, &mut preds_cmp);
                    if let Some(d) = dst {
                        invalidate_local(d.local.index(), &bounds, &mut env, &mut preds_cmp);
                    }
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            invalidate_local(i, &bounds, &mut env, &mut preds_cmp);
                        }
                    }
                }
                Statement::TableRetainMut { table, .. }
                | Statement::TablePairMut { table, .. }
                | Statement::TableForEachPairMut { table, .. } => {
                    invalidate_local(table.local.index(), &bounds, &mut env, &mut preds_cmp);
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            invalidate_local(i, &bounds, &mut env, &mut preds_cmp);
                        }
                    }
                }
                Statement::ColumnsRetainMut { columns, .. } => {
                    invalidate_local(columns.local.index(), &bounds, &mut env, &mut preds_cmp);
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            invalidate_local(i, &bounds, &mut env, &mut preds_cmp);
                        }
                    }
                }
                Statement::TableReserve { table, .. }
                | Statement::TableSet { table, .. }
                | Statement::TableSetAt { table, .. } => {
                    invalidate_local(table.local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::ColumnsReserve { columns, .. }
                | Statement::ColumnsClear { columns, .. }
                | Statement::ColumnsPush { columns, .. }
                | Statement::ColumnsSetAt { columns, .. } => {
                    invalidate_local(columns.local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::CapabilityCall { dst, .. } => {
                    if let Some(d) = dst {
                        invalidate_local(d.local.index(), &bounds, &mut env, &mut preds_cmp);
                    }
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            invalidate_local(i, &bounds, &mut env, &mut preds_cmp);
                        }
                    }
                }
                Statement::Drop { place, .. } => {
                    invalidate_local(place.local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    invalidate_local(local.index(), &bounds, &mut env, &mut preds_cmp);
                }
                Statement::WriteGlobal { .. }
                | Statement::Print { .. }
                | Statement::Assert { .. }
                | Statement::Nop { .. } => {}
            }
        }

        let mut push_edge = |target: BlockId, edge_env: Vec<Option<Range>>| {
            let ti = target.index();
            let merged = match &in_envs[ti] {
                None => edge_env,
                Some(prev) => {
                    let mut out = prev.clone();
                    let mut changed = false;
                    for i in 0..nlocals {
                        let Some(b) = bounds[i] else { continue };
                        let p = prev[i].unwrap_or(b);
                        let n = edge_env[i].unwrap_or(b);
                        let j = p.join(n);
                        let res = if visits[ti] >= 2 { Range::widen(p, j, b) } else { j };
                        if res != p {
                            changed = true;
                        }
                        out[i] = Some(res);
                    }
                    if !changed {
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
            Terminator::Branch { cond, then_block, else_block, .. } => {
                let mut then_env = env.clone();
                let mut else_env = env;
                if let Some(cid) = is_plain_copy_or_move(cond) {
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
                    let di = d.local.index();
                    if bounds[di].is_some() {
                        cenv[di] = bounds[di];
                    }
                }
                for i in 0..nlocals {
                    if bounds[i].is_some() && borrowed[i] {
                        cenv[i] = bounds[i];
                    }
                }
                push_edge(*next, cenv);
            }
            _ => {}
        }
    }

    // Rewrite every CheckedAdd / CheckedSub / CheckedMul proved within bounds.
    let mut changed = false;
    for bid in 0..nblocks {
        let Some(mut env) = in_envs[bid].clone() else {
            continue;
        };
        let bb = &mut f.blocks[bid];
        let reset_local = |li: usize, env: &mut [Option<Range>]| {
            if bounds[li].is_some() {
                env[li] = bounds[li];
            }
        };
        for stmt in &mut bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if !place.is_plain_local() {
                        reset_local(place.local.index(), &mut env);
                        continue;
                    }
                    let li = place.local.index();
                    let Some(b) = bounds[li] else {
                        continue;
                    };
                    if borrowed[li] {
                        env[li] = Some(b);
                        continue;
                    }
                    let next = match rvalue {
                        Rvalue::Use(op) => op_range(&env, op).map(|r| r.intersect(b)).unwrap_or(b),
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            if let (Some(lr), Some(rr)) = (op_range(&env, lhs), op_range(&env, rhs)) {
                                let exact_opt = match *op {
                                    BinOp::CheckedAdd => Some(Range {
                                        lo: lr.lo.checked_add(rr.lo).unwrap_or(i128::MIN),
                                        hi: lr.hi.checked_add(rr.hi).unwrap_or(i128::MAX),
                                    }),
                                    BinOp::CheckedSub => Some(Range {
                                        lo: lr.lo.checked_sub(rr.hi).unwrap_or(i128::MIN),
                                        hi: lr.hi.checked_sub(rr.lo).unwrap_or(i128::MAX),
                                    }),
                                    BinOp::CheckedMul => match (
                                        lr.lo.checked_mul(rr.lo),
                                        lr.lo.checked_mul(rr.hi),
                                        lr.hi.checked_mul(rr.lo),
                                        lr.hi.checked_mul(rr.hi),
                                    ) {
                                        (Some(p0), Some(p1), Some(p2), Some(p3)) => Some(Range {
                                            lo: p0.min(p1).min(p2).min(p3),
                                            hi: p0.max(p1).max(p2).max(p3),
                                        }),
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(exact) = exact_opt {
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
                                eval_binop_range(*op, lr, rr, b).unwrap_or(b)
                            } else {
                                b
                            }
                        }
                        _ => b,
                    };
                    env[li] = Some(next);
                }
                Statement::Swap { a, b, .. } => {
                    reset_local(a.local.index(), &mut env);
                    reset_local(b.local.index(), &mut env);
                }
                Statement::TableRemove { table, dst, .. }
                | Statement::TableSwapRemove { table, dst, .. } => {
                    reset_local(table.local.index(), &mut env);
                    if let Some(d) = dst {
                        reset_local(d.local.index(), &mut env);
                    }
                }
                Statement::TableTake { table, dst, .. } => {
                    reset_local(table.local.index(), &mut env);
                    reset_local(dst.local.index(), &mut env);
                }
                Statement::ColumnsPop { columns, dst, .. }
                | Statement::ColumnsRemove { columns, dst, .. }
                | Statement::ColumnsSwapRemove { columns, dst, .. } => {
                    reset_local(columns.local.index(), &mut env);
                    if let Some(d) = dst {
                        reset_local(d.local.index(), &mut env);
                    }
                }
                Statement::ColumnsWithAt { columns, dst, .. } => {
                    reset_local(columns.local.index(), &mut env);
                    if let Some(d) = dst {
                        reset_local(d.local.index(), &mut env);
                    }
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            reset_local(i, &mut env);
                        }
                    }
                }
                Statement::TableRetainMut { table, .. }
                | Statement::TablePairMut { table, .. }
                | Statement::TableForEachPairMut { table, .. } => {
                    reset_local(table.local.index(), &mut env);
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            reset_local(i, &mut env);
                        }
                    }
                }
                Statement::ColumnsRetainMut { columns, .. } => {
                    reset_local(columns.local.index(), &mut env);
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            reset_local(i, &mut env);
                        }
                    }
                }
                Statement::TableReserve { table, .. }
                | Statement::TableSet { table, .. }
                | Statement::TableSetAt { table, .. } => {
                    reset_local(table.local.index(), &mut env);
                }
                Statement::ColumnsReserve { columns, .. }
                | Statement::ColumnsClear { columns, .. }
                | Statement::ColumnsPush { columns, .. }
                | Statement::ColumnsSetAt { columns, .. } => {
                    reset_local(columns.local.index(), &mut env);
                }
                Statement::CapabilityCall { dst, .. } => {
                    if let Some(d) = dst {
                        reset_local(d.local.index(), &mut env);
                    }
                    for (i, &is_b) in borrowed.iter().enumerate() {
                        if is_b {
                            reset_local(i, &mut env);
                        }
                    }
                }
                Statement::Drop { place, .. } => {
                    reset_local(place.local.index(), &mut env);
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    reset_local(local.index(), &mut env);
                }
                Statement::WriteGlobal { .. }
                | Statement::Print { .. }
                | Statement::Assert { .. }
                | Statement::Nop { .. } => {}
            }
        }
    }
    changed
}

/// Checks whether a statement assigns `dst = local_or_const OP local_or_const` and is pure.
fn stmt_written_local(stmt: &Statement) -> Option<LocalId> {
    match stmt {
        Statement::Assign { place, .. } if place.is_plain_local() => Some(place.local),
        Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => Some(*local),
        _ => None,
    }
}

fn stmt_is_pure(stmt: &Statement) -> bool {
    match stmt {
        Statement::StorageLive { .. } | Statement::StorageDead { .. } => true,
        Statement::Assign { place, rvalue, .. } if place.is_plain_local() => matches!(
            rvalue,
            Rvalue::Use(_)
                | Rvalue::BinaryOp {
                    op: BinOp::CheckedAdd
                        | BinOp::WrapAdd
                        | BinOp::CheckedRem
                        | BinOp::BitAnd
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge,
                    ..
                }
        ),
        _ => false,
    }
}

fn is_plain_const_init_in_preheader(f: &Function, pre: BlockId, local: LocalId) -> Option<i128> {
    let mut val = None;
    for stmt in &f.blocks[pre.index()].stmts {
        if let Statement::Assign { place, rvalue, .. } = stmt {
            if place.is_plain_local() && place.local == local {
                match rvalue {
                    Rvalue::Use(Operand::Const(c)) => val = const_i128(c).map(|(v, _)| v),
                    _ => return None,
                }
            }
        }
    }
    val
}

enum DeltaBound {
    Const(i128),
    ConstPlusInvariant { base: i128, inv: LocalId },
}

/// Specializes a pure single-exit counting loop (`while i < n`) with one
/// monotonically non-negative accumulator (`acc = acc + delta`, `acc_0 == 0`,
/// `i_0 == 0`, `i = i + 1`) by emitting an exact, overflow-free preheader
/// guard jumping to a cloned fast loop using `WrapAdd`.
///
/// Covers patterns like `acc = acc + (i & 255)` and `acc = acc + (i % 97) + step`
/// while preserving 100% identical trap semantics whenever the guard fails.
fn try_guard_counting_loop(f: &mut Function) -> bool {
    // Build predecessor list.
    let nblocks = f.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); nblocks];
    for bb in &f.blocks {
        match &bb.terminator {
            Terminator::Goto(t) => preds[t.index()].push(bb.id),
            Terminator::Branch { then_block, else_block, .. } => {
                preds[then_block.index()].push(bb.id);
                preds[else_block.index()].push(bb.id);
            }
            Terminator::SwitchInt { targets, otherwise, .. } => {
                for (_, t) in targets {
                    preds[t.index()].push(bb.id);
                }
                preds[otherwise.index()].push(bb.id);
            }
            Terminator::Call { next, .. } => preds[next.index()].push(bb.id),
            _ => {}
        }
    }

    // Look for preheader -> header -> body -> header, with header -> exit.
    for hdr_idx in 0..nblocks {
        let hdr_id = BlockId(hdr_idx as u32);
        if preds[hdr_idx].len() != 2 {
            continue;
        }
        let Terminator::Branch { cond, then_block: body_id, else_block: exit_id, span: hdr_span } =
            f.blocks[hdr_idx].terminator.clone()
        else {
            continue;
        };
        let Terminator::Goto(back_id) = f.blocks[body_id.index()].terminator else {
            continue;
        };
        if back_id != hdr_id || preds[body_id.index()] != [hdr_id] {
            continue;
        }
        let pre_id = if preds[hdr_idx][0] == body_id {
            preds[hdr_idx][1]
        } else if preds[hdr_idx][1] == body_id {
            preds[hdr_idx][0]
        } else {
            continue;
        };
        if !matches!(f.blocks[pre_id.index()].terminator, Terminator::Goto(t) if t == hdr_id) {
            continue;
        }
        if !f.blocks[hdr_idx].stmts.iter().all(stmt_is_pure)
            || !f.blocks[body_id.index()].stmts.iter().all(stmt_is_pure)
        {
            continue;
        }

        // Match header condition `cond = i < n` where `i` and `n` are signed/unsigned int locals.
        let Some(cond_local) = is_plain_copy_or_move(&cond) else {
            continue;
        };
        let Some((idx_var, n_var)) = f.blocks[hdr_idx].stmts.iter().rev().find_map(|s| match s {
            Statement::Assign {
                place,
                rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs },
                ..
            } if place.is_plain_local() && place.local == cond_local => {
                Some((is_plain_copy_or_move(lhs)?, is_plain_copy_or_move(rhs)?))
            }
            _ => None,
        }) else {
            continue;
        };
        let ty = f.locals[idx_var.index()].ty.clone();
        if ty != f.locals[n_var.index()].ty {
            continue;
        }
        let Some(bounds) = Range::for_type(&ty) else {
            continue;
        };
        let Some(0) = is_plain_const_init_in_preheader(f, pre_id, idx_var) else {
            continue;
        };

        // Ensure no borrowed locals among anything written in the loop, and track
        // every written local (including temporaries) so loop-written temps are
        // never treated as loop-invariant or silently overwritten mid-body.
        let mut written_in_body = BTreeSet::new();
        let mut all_written_in_body = BTreeSet::new();
        let mut temp_write_counts: HashMap<LocalId, usize> = HashMap::new();
        for s in &f.blocks[body_id.index()].stmts {
            if let Some(l) = stmt_written_local(s) {
                all_written_in_body.insert(l);
                if f.locals[l.index()].is_temporary {
                    if matches!(s, Statement::Assign { .. }) {
                        *temp_write_counts.entry(l).or_insert(0) += 1;
                    }
                } else {
                    written_in_body.insert(l);
                }
            }
        }
        if written_in_body.len() != 2
            || !written_in_body.contains(&idx_var)
            || temp_write_counts.values().any(|&c| c > 1)
        {
            continue;
        }
        let Some(&acc_var) = written_in_body.iter().find(|&&l| l != idx_var) else {
            continue;
        };
        if f.locals[acc_var.index()].ty != ty {
            continue;
        }
        let Some(acc_init) = is_plain_const_init_in_preheader(f, pre_id, acc_var) else {
            continue;
        };
        if acc_init < 0 || written_in_body.contains(&n_var) {
            continue;
        }
        let is_borrowed = f.blocks.iter().any(|bb| {
            bb.stmts.iter().any(|s| {
                matches!(s, Statement::Assign { rvalue: Rvalue::Borrow { place, .. }, .. }
                    if place.local == idx_var || place.local == acc_var || place.local == n_var)
            })
        });
        if is_borrowed {
            continue;
        }

        // Track simple per-statement symbolic bounds within the loop body.
        // We accept:
        //   tmp = i & mask (mask >= 0)                   -> Const(mask)
        //   tmp = i % d    (d > 0)                       -> Const(d - 1)
        //   tmp = bounded_const + inv_local              -> ConstPlusInvariant { base, inv }
        //   tmp = acc + bounded                          -> records accumulator update (or base for + inv)
        //   tmp = (acc + bounded) + inv_local            -> left-associative accumulator update
        //   tmp = i + 1                                  -> records index increment
        let mut sym_bound: HashMap<LocalId, (DeltaBound, Vec<usize>)> = HashMap::new();
        let mut acc_plus_base: HashMap<LocalId, (i128, Vec<usize>)> = HashMap::new();
        let mut acc_delta_by_local: HashMap<LocalId, (DeltaBound, Vec<usize>)> = HashMap::new();
        let mut acc_aliases: BTreeSet<LocalId> = BTreeSet::from([acc_var]);
        let mut idx_aliases: BTreeSet<LocalId> = BTreeSet::from([idx_var]);
        let mut acc_delta: Option<(DeltaBound, Vec<usize>)> = None;
        let mut idx_inc_stmt: Option<usize> = None;
        let mut acc_updates = 0usize;
        let mut idx_updates = 0usize;
        let mut idx_inc_ok = false;
        let mut safe_to_rewrite = true;
        let mut inv_guard: Option<(i128, LocalId)> = None;

        for (si, stmt) in f.blocks[body_id.index()].stmts.iter().enumerate() {
            let Statement::Assign { place, rvalue, .. } = stmt else {
                continue;
            };
            if !place.is_plain_local() {
                safe_to_rewrite = false;
                break;
            }
            let dst = place.local;
            match rvalue {
                Rvalue::Use(op) => {
                    if dst == idx_var {
                        idx_updates += 1;
                        idx_aliases.remove(&dst);
                        if let Some(src) = is_plain_copy_or_move(op) {
                            if idx_inc_ok && src.index() < f.locals.len() && f.locals[src.index()].is_temporary {
                                continue;
                            }
                        }
                        safe_to_rewrite = false;
                        break;
                    }
                    if dst == acc_var {
                        acc_updates += 1;
                        acc_aliases.remove(&dst);
                        if let Some(src) = is_plain_copy_or_move(op) {
                            if let Some(entry) = acc_delta_by_local.get(&src) {
                                acc_delta = Some(match &entry.0 {
                                    DeltaBound::Const(c) => (DeltaBound::Const(*c), entry.1.clone()),
                                    DeltaBound::ConstPlusInvariant { base, inv } => (
                                        DeltaBound::ConstPlusInvariant { base: *base, inv: *inv },
                                        entry.1.clone(),
                                    ),
                                });
                                continue;
                            }
                        }
                        safe_to_rewrite = false;
                        break;
                    }
                    let copy_src = is_plain_copy_or_move(op);
                    let src_is_acc = copy_src.is_some_and(|s| acc_aliases.contains(&s));
                    let src_is_idx = copy_src.is_some_and(|s| idx_aliases.contains(&s));
                    acc_aliases.remove(&dst);
                    idx_aliases.remove(&dst);
                    if let Some(src) = copy_src {
                        if src_is_acc {
                            acc_aliases.insert(dst);
                        }
                        if src_is_idx {
                            idx_aliases.insert(dst);
                        }
                        if let Some(base) = acc_plus_base.get(&src) {
                            acc_plus_base.insert(dst, base.clone());
                        }
                        if let Some(entry) = acc_delta_by_local.get(&src) {
                            let cloned = match &entry.0 {
                                DeltaBound::Const(c) => DeltaBound::Const(*c),
                                DeltaBound::ConstPlusInvariant { base, inv } => {
                                    DeltaBound::ConstPlusInvariant { base: *base, inv: *inv }
                                }
                            };
                            acc_delta_by_local.insert(dst, (cloned, entry.1.clone()));
                        }
                        if let Some((b, stmts)) = sym_bound.get(&src) {
                            let cloned = match b {
                                DeltaBound::Const(c) => DeltaBound::Const(*c),
                                DeltaBound::ConstPlusInvariant { base, inv } => {
                                    DeltaBound::ConstPlusInvariant { base: *base, inv: *inv }
                                }
                            };
                            sym_bound.insert(dst, (cloned, stmts.clone()));
                        }
                    }
                }
                Rvalue::BinaryOp { op: BinOp::BitAnd, lhs, rhs } => {
                    let lhs_is_idx = is_plain_copy_or_move(lhs).is_some_and(|l| idx_aliases.contains(&l));
                    acc_aliases.remove(&dst);
                    idx_aliases.remove(&dst);
                    if lhs_is_idx {
                        if let Operand::Const(c) = rhs {
                            if let Some((m, _)) = const_i128(c) {
                                if m >= 0 {
                                    sym_bound.insert(dst, (DeltaBound::Const(m), Vec::new()));
                                    continue;
                                }
                            }
                        }
                    }
                    safe_to_rewrite = false;
                    break;
                }
                Rvalue::BinaryOp { op: BinOp::CheckedRem, lhs, rhs } => {
                    let lhs_is_idx = is_plain_copy_or_move(lhs).is_some_and(|l| idx_aliases.contains(&l));
                    acc_aliases.remove(&dst);
                    idx_aliases.remove(&dst);
                    if lhs_is_idx {
                        if let Operand::Const(c) = rhs {
                            if let Some((d, _)) = const_i128(c) {
                                if d > 0 {
                                    sym_bound.insert(dst, (DeltaBound::Const(d - 1), Vec::new()));
                                    continue;
                                }
                            }
                        }
                    }
                    safe_to_rewrite = false;
                    break;
                }
                Rvalue::BinaryOp { op: op @ (BinOp::CheckedAdd | BinOp::WrapAdd), lhs, rhs } => {
                    let is_checked = *op == BinOp::CheckedAdd;
                    let ll = is_plain_copy_or_move(lhs);
                    let rl = is_plain_copy_or_move(rhs);
                    let ll_is_idx = ll.is_some_and(|l| idx_aliases.contains(&l));
                    let ll_is_acc = ll.is_some_and(|l| acc_aliases.contains(&l));
                    acc_aliases.remove(&dst);
                    idx_aliases.remove(&dst);
                    if ll_is_idx && is_const_val(rhs, 1) {
                        idx_inc_ok = true;
                        if dst == idx_var {
                            idx_updates += 1;
                        }
                        if is_checked {
                            idx_inc_stmt = Some(si);
                        }
                        continue;
                    }
                    if ll_is_acc {
                        if let Some(src) = rl {
                            if let Some((b, bstmts)) = sym_bound.get(&src) {
                                let mut chain = bstmts.clone();
                                if is_checked {
                                    chain.push(si);
                                }
                                let cloned = match b {
                                    DeltaBound::Const(c) => {
                                        acc_plus_base.insert(dst, (*c, chain.clone()));
                                        DeltaBound::Const(*c)
                                    }
                                    DeltaBound::ConstPlusInvariant { base, inv } => {
                                        DeltaBound::ConstPlusInvariant { base: *base, inv: *inv }
                                    }
                                };
                                if dst == acc_var {
                                    acc_updates += 1;
                                    acc_delta = Some((cloned, chain));
                                } else {
                                    acc_delta_by_local.insert(dst, (cloned, chain));
                                }
                                continue;
                            }
                        }
                    }
                    if let (Some(src), Some(inv)) = (ll, rl) {
                        if !all_written_in_body.contains(&inv) && f.locals[inv.index()].ty == ty {
                            if let Some((base, bstmts)) = acc_plus_base.get(&src) {
                                if inv_guard.is_none() || inv_guard == Some((*base, inv)) {
                                    inv_guard = Some((*base, inv));
                                    let mut chain = bstmts.clone();
                                    if is_checked {
                                        chain.push(si);
                                    }
                                    let d = DeltaBound::ConstPlusInvariant { base: *base, inv };
                                    if dst == acc_var {
                                        acc_updates += 1;
                                        acc_delta = Some((d, chain));
                                    } else {
                                        acc_delta_by_local.insert(dst, (d, chain));
                                    }
                                    continue;
                                }
                            }
                            if let Some((DeltaBound::Const(base), bstmts)) = sym_bound.get(&src) {
                                if inv_guard.is_none() || inv_guard == Some((*base, inv)) {
                                    inv_guard = Some((*base, inv));
                                    let mut chain = bstmts.clone();
                                    if is_checked {
                                        chain.push(si);
                                    }
                                    sym_bound.insert(
                                        dst,
                                        (DeltaBound::ConstPlusInvariant { base: *base, inv }, chain),
                                    );
                                    continue;
                                }
                            }
                        }
                    }
                    safe_to_rewrite = false;
                    break;
                }
                _ => {
                    safe_to_rewrite = false;
                    break;
                }
            }
        }

        let Some((delta, mut fast_stmts_indices)) = acc_delta else {
            continue;
        };
        if let Some(si) = idx_inc_stmt {
            fast_stmts_indices.push(si);
        }
        // Reject dead/unrelated checked adds rather than risk rewriting an unguarded one.
        let all_checked_adds_in_chain = f.blocks[body_id.index()].stmts.iter().enumerate().all(|(si, s)| {
            !matches!(s, Statement::Assign { rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, .. }, .. })
                || fast_stmts_indices.contains(&si)
        });
        if !safe_to_rewrite
            || !all_checked_adds_in_chain
            || !idx_inc_ok
            || idx_updates != 1
            || acc_updates != 1
            || fast_stmts_indices.is_empty()
        {
            continue;
        }
        let headroom = bounds.hi - acc_init;
        if headroom <= 0 {
            continue;
        }
        match &delta {
            DeltaBound::Const(d) if *d <= 0 || inv_guard.is_some() => continue,
            DeltaBound::ConstPlusInvariant { base, .. } if *base < 0 || *base >= bounds.hi => continue,
            _ => {}
        }

        // Verify delta's step invariant is consistent with inv_guard and build preheader check.
        let fast_hdr_id = f.add_block();
        let fast_body_id = f.add_block();
        let guard_bb_id = f.add_block();

        let mut fast_hdr = f.blocks[hdr_idx].clone();
        fast_hdr.id = fast_hdr_id;
        let mut fast_body = f.blocks[body_id.index()].clone();
        fast_body.id = fast_body_id;
        fast_body.terminator = Terminator::Goto(fast_hdr_id);
        fast_hdr.terminator = Terminator::Branch {
            cond,
            then_block: fast_body_id,
            else_block: exit_id,
            span: hdr_span,
        };
        for si in fast_stmts_indices {
            if let Statement::Assign { rvalue: Rvalue::BinaryOp { op, .. }, .. } =
                &mut fast_body.stmts[si]
            {
                *op = BinOp::WrapAdd;
            }
        }

        let mut guard_stmts = Vec::new();
        let ok_local = match delta {
            DeltaBound::Const(d) => {
                let max_n = headroom / d;
                let Some(max_n_c) = make_const(&ty, max_n) else {
                    continue;
                };
                let cond_n = f.add_local("_ovf_guard_n", Type::Bool, true, hdr_span);
                guard_stmts.push(Statement::Assign {
                    place: Place::local(cond_n),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Le,
                        lhs: Operand::copy_local(n_var),
                        rhs: Operand::Const(max_n_c),
                    },
                    span: hdr_span,
                });
                cond_n
            }
            DeltaBound::ConstPlusInvariant { base, inv } => {
                let Some(base_c) = make_const(&ty, base) else { continue };
                let Some(head_c) = make_const(&ty, headroom) else { continue };
                let Some(max_inv_c) = make_const(&ty, bounds.hi - base) else { continue };
                // Guard: (inv >= min_inv) && (inv <= MAX - base) && (n <= headroom / (base + inv))
                // where min_inv = 1 when base == 0 so divisor (base + inv) is strictly positive.
                let inv_pos = f.add_local("_ovf_inv_pos", Type::Bool, true, hdr_span);
                let inv_hi = f.add_local("_ovf_inv_hi", Type::Bool, true, hdr_span);
                let inv_ok = f.add_local("_ovf_inv_ok", Type::Bool, true, hdr_span);
                let step_min = if base == 0 { 1 } else { 0 };
                let Some(min_inv_c) = make_const(&ty, step_min) else { continue };
                guard_stmts.push(Statement::Assign {
                    place: Place::local(inv_pos),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Ge,
                        lhs: Operand::copy_local(inv),
                        rhs: Operand::Const(min_inv_c),
                    },
                    span: hdr_span,
                });
                guard_stmts.push(Statement::Assign {
                    place: Place::local(inv_hi),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::Le,
                        lhs: Operand::copy_local(inv),
                        rhs: Operand::Const(max_inv_c),
                    },
                    span: hdr_span,
                });
                guard_stmts.push(Statement::Assign {
                    place: Place::local(inv_ok),
                    rvalue: Rvalue::BinaryOp {
                        op: BinOp::And,
                        lhs: Operand::copy_local(inv_pos),
                        rhs: Operand::copy_local(inv_hi),
                    },
                    span: hdr_span,
                });
                // Second block computes `headroom / (base + inv)` only when `inv_ok` holds.
                let div_bb = guard_bb_id;
                let max_step_bb = f.add_block();
                let step_sum = f.add_local("_ovf_step", ty.clone(), true, hdr_span);
                let max_n = f.add_local("_ovf_max_n", ty.clone(), true, hdr_span);
                let n_ok = f.add_local("_ovf_guard_n", Type::Bool, true, hdr_span);
                f.blocks[div_bb.index()].stmts = guard_stmts;
                f.blocks[div_bb.index()].terminator = Terminator::Branch {
                    cond: Operand::copy_local(inv_ok),
                    then_block: max_step_bb,
                    else_block: hdr_id,
                    span: hdr_span,
                };
                f.blocks[max_step_bb.index()].stmts = vec![
                    Statement::Assign {
                        place: Place::local(step_sum),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::WrapAdd,
                            lhs: Operand::Const(base_c),
                            rhs: Operand::copy_local(inv),
                        },
                        span: hdr_span,
                    },
                    Statement::Assign {
                        place: Place::local(max_n),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::CheckedDiv,
                            lhs: Operand::Const(head_c),
                            rhs: Operand::copy_local(step_sum),
                        },
                        span: hdr_span,
                    },
                    Statement::Assign {
                        place: Place::local(n_ok),
                        rvalue: Rvalue::BinaryOp {
                            op: BinOp::Le,
                            lhs: Operand::copy_local(n_var),
                            rhs: Operand::copy_local(max_n),
                        },
                        span: hdr_span,
                    },
                ];
                f.blocks[max_step_bb.index()].terminator = Terminator::Branch {
                    cond: Operand::copy_local(n_ok),
                    then_block: fast_hdr_id,
                    else_block: hdr_id,
                    span: hdr_span,
                };
                f.blocks[fast_hdr_id.index()] = fast_hdr;
                f.blocks[fast_body_id.index()] = fast_body;
                f.blocks[pre_id.index()].terminator = Terminator::Goto(div_bb);
                return true;
            }
        };
        f.blocks[guard_bb_id.index()].stmts = guard_stmts;
        f.blocks[guard_bb_id.index()].terminator = Terminator::Branch {
            cond: Operand::copy_local(ok_local),
            then_block: fast_hdr_id,
            else_block: hdr_id,
            span: hdr_span,
        };
        f.blocks[fast_hdr_id.index()] = fast_hdr;
        f.blocks[fast_body_id.index()] = fast_body;
        f.blocks[pre_id.index()].terminator = Terminator::Goto(guard_bb_id);
        return true;
    }
    false
}

/// Runs sound interval overflow-check elision and guarded counting-loop
/// specialization on a cloned `Function` when any rewrite applies.
pub(crate) fn rewrite(f: &Function) -> Option<Function> {
    let mut cloned = f.clone();
    let a = elide_proven_intervals(&mut cloned);
    let b = try_guard_counting_loop(&mut cloned);
    (a || b).then_some(cloned)
}
