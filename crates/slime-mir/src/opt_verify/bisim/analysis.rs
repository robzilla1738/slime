use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ir::{BinOp, ConstValue, Function, Operand, Place, Projection, Rvalue, Statement, Terminator};
use crate::opt_verify::smt::{type_key, Interval};
use crate::types::{BlockId, LocalId};

/// Computes an independent conservative `i128` interval invariant at entry to each block.
pub(super) fn compute_entry_intervals(f: &Function) -> Vec<Option<Vec<Option<Interval>>>> {
    let nblocks = f.blocks.len();
    let nlocals = f.locals.len();
    let bounds: Vec<Option<Interval>> = f
        .locals
        .iter()
        .map(|l| Interval::for_type_key(&type_key(&l.ty)))
        .collect();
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
    let mut in_env: Vec<Option<Vec<Option<Interval>>>> = vec![None; nblocks];
    let mut visits = vec![0u32; nblocks];
    if nblocks == 0 {
        return in_env;
    }
    in_env[f.entry_block.index()] = Some(bounds.clone());
    let mut q = VecDeque::new();
    q.push_back(f.entry_block);

    let plain = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    };
    let op_iv = |env: &[Option<Interval>], op: &Operand| match op {
        Operand::Const(c) => match *c {
            ConstValue::I32(v) => Some(Interval::exact(v as i128)),
            ConstValue::U32(v) => Some(Interval::exact(v as i128)),
            ConstValue::I64(v) => Some(Interval::exact(v as i128)),
            ConstValue::U64(v) => Some(Interval::exact(v as i128)),
            _ => None,
        },
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => env[p.local.index()],
        _ => None,
    };
    let reset = |li: usize,
                 env: &mut [Option<Interval>],
                 preds: &mut [Option<(LocalId, BinOp, Operand)>],
                 copy_of: &mut [Option<LocalId>]| {
        env[li] = bounds[li];
        preds[li] = None;
        let lid = LocalId(li as u32);
        for slot in preds.iter_mut() {
            if matches!(slot, Some((xl, _, rhs)) if *xl == lid || plain(rhs) == Some(lid)) {
                *slot = None;
            }
        }
        copy_of[li] = None;
        for slot in copy_of.iter_mut() {
            if *slot == Some(lid) {
                *slot = None;
            }
        }
    };

    while let Some(bid) = q.pop_front() {
        let Some(mut env) = in_env[bid.index()].clone() else {
            continue;
        };
        visits[bid.index()] += 1;
        let mut preds: Vec<Option<(LocalId, BinOp, Operand)>> = vec![None; nlocals];
        let mut copy_of: Vec<Option<LocalId>> = vec![None; nlocals];
        let bb = &f.blocks[bid.index()];
        for s in &bb.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    let li = place.local.index();
                    if !place.is_plain_local() || borrowed.contains(&place.local) {
                        reset(li, &mut env, &mut preds, &mut copy_of);
                        continue;
                    }
                    if let Some(b) = bounds[li] {
                        let next_copy = match rvalue {
                            Rvalue::Use(op) => plain(op).and_then(|src| {
                                if !borrowed.contains(&src)
                                    && bounds[src.index()].is_some()
                                    && f.locals[src.index()].ty == f.locals[li].ty
                                {
                                    let root = copy_of[src.index()].unwrap_or(src);
                                    (root != place.local).then_some(root)
                                } else {
                                    None
                                }
                            }),
                            _ => None,
                        };
                        let next = match rvalue {
                            Rvalue::Use(op) => op_iv(&env, op).and_then(|r| r.intersect(b)).unwrap_or(b),
                            Rvalue::BinaryOp { op, lhs, rhs } => match (op_iv(&env, lhs), op_iv(&env, rhs)) {
                                (Some(l), Some(r)) => match op {
                                    BinOp::CheckedAdd | BinOp::WrapAdd => l
                                        .lo
                                        .checked_add(r.lo)
                                        .zip(l.hi.checked_add(r.hi))
                                        .map(|(lo, hi)| Interval { lo, hi })
                                        .filter(|iv| iv.contains_bounds(b))
                                        .unwrap_or(b),
                                    BinOp::CheckedSub | BinOp::WrapSub => l
                                        .lo
                                        .checked_sub(r.hi)
                                        .zip(l.hi.checked_sub(r.lo))
                                        .map(|(lo, hi)| Interval { lo, hi })
                                        .filter(|iv| iv.contains_bounds(b))
                                        .unwrap_or(b),
                                    BinOp::CheckedMul | BinOp::WrapMul => {
                                        match (
                                            l.lo.checked_mul(r.lo),
                                            l.lo.checked_mul(r.hi),
                                            l.hi.checked_mul(r.lo),
                                            l.hi.checked_mul(r.hi),
                                        ) {
                                            (Some(p0), Some(p1), Some(p2), Some(p3)) => {
                                                let iv = Interval {
                                                    lo: p0.min(p1).min(p2).min(p3),
                                                    hi: p0.max(p1).max(p2).max(p3),
                                                };
                                                if iv.contains_bounds(b) { iv } else { b }
                                            }
                                            _ => b,
                                        }
                                    }
                                    BinOp::BitAnd if r.lo == r.hi && r.lo >= 0 => {
                                        Interval { lo: 0, hi: r.hi }.intersect(b).unwrap_or(b)
                                    }
                                    BinOp::CheckedRem if r.lo == r.hi && r.lo > 0 => {
                                        let d = r.lo;
                                        let iv = if l.lo >= 0 {
                                            Interval { lo: 0, hi: d - 1 }
                                        } else {
                                            Interval { lo: -(d - 1), hi: d - 1 }
                                        };
                                        iv.intersect(b).unwrap_or(b)
                                    }
                                    _ => b,
                                },
                                _ => b,
                            },
                            _ => b,
                        };
                        reset(li, &mut env, &mut preds, &mut copy_of);
                        env[li] = Some(next);
                        copy_of[li] = next_copy;
                    } else {
                        let saved = match rvalue {
                            Rvalue::BinaryOp { op, lhs, rhs }
                                if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) =>
                            {
                                plain(lhs)
                                    .map(|xl| copy_of[xl.index()].unwrap_or(xl))
                                    .filter(|xl| {
                                        xl.index() != li
                                            && !borrowed.contains(xl)
                                            && plain(rhs).is_none_or(|rl| {
                                                let rl = copy_of[rl.index()].unwrap_or(rl);
                                                rl.index() != li && !borrowed.contains(&rl)
                                            })
                                    })
                                    .map(|xl| {
                                        let r = match plain(rhs).and_then(|rl| copy_of[rl.index()]) {
                                            Some(root) => Operand::copy_local(root),
                                            None => rhs.clone(),
                                        };
                                        (xl, *op, r)
                                    })
                            }
                            _ => None,
                        };
                        reset(li, &mut env, &mut preds, &mut copy_of);
                        preds[li] = saved;
                    }
                }
                Statement::Swap { a, b, .. } => {
                    reset(a.local.index(), &mut env, &mut preds, &mut copy_of);
                    reset(b.local.index(), &mut env, &mut preds, &mut copy_of);
                }
                Statement::Drop { place, .. } => reset(place.local.index(), &mut env, &mut preds, &mut copy_of),
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    reset(local.index(), &mut env, &mut preds, &mut copy_of);
                }
                Statement::CapabilityCall { dst, .. } => {
                    if let Some(d) = dst {
                        reset(d.local.index(), &mut env, &mut preds, &mut copy_of);
                    }
                    for &bl in &borrowed {
                        reset(bl.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::TableRetainMut { table, .. }
                | Statement::TablePairMut { table, .. }
                | Statement::TableForEachPairMut { table, .. } => {
                    reset(table.local.index(), &mut env, &mut preds, &mut copy_of);
                    for &bl in &borrowed {
                        reset(bl.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::ColumnsRetainMut { columns, .. } => {
                    reset(columns.local.index(), &mut env, &mut preds, &mut copy_of);
                    for &bl in &borrowed {
                        reset(bl.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::ColumnsWithAt { columns, dst, .. } => {
                    reset(columns.local.index(), &mut env, &mut preds, &mut copy_of);
                    if let Some(d) = dst {
                        reset(d.local.index(), &mut env, &mut preds, &mut copy_of);
                    }
                    for &bl in &borrowed {
                        reset(bl.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::TableRemove { table, dst, .. }
                | Statement::TableSwapRemove { table, dst, .. } => {
                    reset(table.local.index(), &mut env, &mut preds, &mut copy_of);
                    if let Some(d) = dst {
                        reset(d.local.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::TableTake { table, dst, .. } => {
                    reset(table.local.index(), &mut env, &mut preds, &mut copy_of);
                    reset(dst.local.index(), &mut env, &mut preds, &mut copy_of);
                }
                Statement::ColumnsPop { columns, dst, .. }
                | Statement::ColumnsRemove { columns, dst, .. }
                | Statement::ColumnsSwapRemove { columns, dst, .. } => {
                    reset(columns.local.index(), &mut env, &mut preds, &mut copy_of);
                    if let Some(d) = dst {
                        reset(d.local.index(), &mut env, &mut preds, &mut copy_of);
                    }
                }
                Statement::TableReserve { table, .. }
                | Statement::TableSet { table, .. }
                | Statement::TableSetAt { table, .. } => {
                    reset(table.local.index(), &mut env, &mut preds, &mut copy_of);
                }
                Statement::ColumnsReserve { columns, .. }
                | Statement::ColumnsClear { columns, .. }
                | Statement::ColumnsPush { columns, .. }
                | Statement::ColumnsSetAt { columns, .. } => {
                    reset(columns.local.index(), &mut env, &mut preds, &mut copy_of);
                }
                Statement::WriteGlobal { .. }
                | Statement::Print { .. }
                | Statement::Assert { .. }
                | Statement::Nop { .. } => {}
            }
        }

        let mut push = |t: BlockId, edge: Vec<Option<Interval>>| {
            let ti = t.index();
            if ti >= nblocks {
                return;
            }
            let merged = match &in_env[ti] {
                None => edge,
                Some(prev) => {
                    let mut out = prev.clone();
                    let mut changed = false;
                    for i in 0..nlocals {
                        let Some(b) = bounds[i] else { continue };
                        let p = prev[i].unwrap_or(b);
                        let n = edge[i].unwrap_or(b);
                        let j = Interval { lo: p.lo.min(n.lo), hi: p.hi.max(n.hi) };
                        let res = if visits[ti] >= 2 {
                            Interval {
                                lo: if j.lo < p.lo { b.lo } else { p.lo },
                                hi: if j.hi > p.hi { b.hi } else { p.hi },
                            }
                        } else {
                            j
                        };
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
            in_env[ti] = Some(merged);
            q.push_back(t);
        };

        match &bb.terminator {
            Terminator::Goto(t) => push(*t, env),
            Terminator::Branch { cond, then_block, else_block, .. } => {
                let mut te = env.clone();
                let mut ee = env;
                if let Some(cid) = plain(cond) {
                    if let Some((xl, cmp, rhs)) = preds[cid.index()].clone() {
                        if let (Some(xb), Some(rr)) = (bounds[xl.index()], op_iv(&te, &rhs)) {
                            let xr = te[xl.index()].unwrap_or(xb);
                            let (tr, er) = match cmp {
                                BinOp::Lt => (
                                    Interval { lo: xr.lo, hi: xr.hi.min(rr.hi.saturating_sub(1)) },
                                    Interval { lo: xr.lo.max(rr.lo), hi: xr.hi },
                                ),
                                BinOp::Le => (
                                    Interval { lo: xr.lo, hi: xr.hi.min(rr.hi) },
                                    Interval { lo: xr.lo.max(rr.lo.saturating_add(1)), hi: xr.hi },
                                ),
                                BinOp::Gt => (
                                    Interval { lo: xr.lo.max(rr.lo.saturating_add(1)), hi: xr.hi },
                                    Interval { lo: xr.lo, hi: xr.hi.min(rr.hi) },
                                ),
                                BinOp::Ge => (
                                    Interval { lo: xr.lo.max(rr.lo), hi: xr.hi },
                                    Interval { lo: xr.lo, hi: xr.hi.min(rr.hi.saturating_sub(1)) },
                                ),
                                _ => (xr, xr),
                            };
                            if let Some(iv) = tr.intersect(xb) {
                                te[xl.index()] = Some(iv);
                                for (ci, root) in copy_of.iter().enumerate() {
                                    if *root == Some(xl) {
                                        if let Some(cb) = bounds[ci] {
                                            let cur = te[ci].unwrap_or(cb);
                                            if let Some(civ) = cur.intersect(iv) {
                                                te[ci] = Some(civ);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(iv) = er.intersect(xb) {
                                ee[xl.index()] = Some(iv);
                                for (ci, root) in copy_of.iter().enumerate() {
                                    if *root == Some(xl) {
                                        if let Some(cb) = bounds[ci] {
                                            let cur = ee[ci].unwrap_or(cb);
                                            if let Some(civ) = cur.intersect(iv) {
                                                ee[ci] = Some(civ);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                push(*then_block, te);
                push(*else_block, ee);
            }
            Terminator::SwitchInt { targets, otherwise, .. } => {
                for (_, tb) in targets {
                    push(*tb, env.clone());
                }
                push(*otherwise, env);
            }
            Terminator::Call { dst, next, .. } => {
                let mut ce = env;
                if let Some(d) = dst {
                    ce[d.local.index()] = bounds[d.local.index()];
                }
                for &bl in &borrowed {
                    ce[bl.index()] = bounds[bl.index()];
                }
                push(*next, ce);
            }
            Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
    in_env
}

/// Computes independent `lhs < rhs` facts (unborrowed same-width integer locals)
/// that hold at entry to each reachable block.
pub(super) fn compute_entry_lt_facts(f: &Function) -> Vec<Option<BTreeSet<(LocalId, LocalId)>>> {
    let nblocks = f.blocks.len();
    let nlocals = f.locals.len();
    let mut in_lt: Vec<Option<BTreeSet<(LocalId, LocalId)>>> = vec![None; nblocks];
    if nblocks == 0 {
        return in_lt;
    }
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
    let is_int = |lid: LocalId| {
        matches!(
            f.locals.get(lid.index()).map(|l| &l.ty),
            Some(crate::types::Type::I32 | crate::types::Type::U32 | crate::types::Type::I64 | crate::types::Type::U64)
        )
    };
    let plain = |op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => Some(p.local),
        _ => None,
    };
    let kill = |lid: LocalId,
                lt: &mut BTreeSet<(LocalId, LocalId)>,
                preds: &mut [Option<(LocalId, LocalId)>],
                copy_of: &mut [Option<LocalId>]| {
        lt.retain(|&(a, b)| a != lid && b != lid);
        preds[lid.index()] = None;
        for slot in preds.iter_mut() {
            if matches!(slot, Some((a, b)) if *a == lid || *b == lid) {
                *slot = None;
            }
        }
        copy_of[lid.index()] = None;
        for slot in copy_of.iter_mut() {
            if *slot == Some(lid) {
                *slot = None;
            }
        }
    };

    in_lt[f.entry_block.index()] = Some(BTreeSet::new());
    let mut q = VecDeque::new();
    q.push_back(f.entry_block);
    let mut visits = vec![0u32; nblocks];

    while let Some(bid) = q.pop_front() {
        let Some(mut lt) = in_lt[bid.index()].clone() else {
            continue;
        };
        visits[bid.index()] += 1;
        if visits[bid.index()] > 16 {
            in_lt[bid.index()] = Some(BTreeSet::new());
            continue;
        }
        let mut preds: Vec<Option<(LocalId, LocalId)>> = vec![None; nlocals];
        let mut copy_of: Vec<Option<LocalId>> = vec![None; nlocals];
        let bb = &f.blocks[bid.index()];
        for s in &bb.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } => {
                    let li = place.local.index();
                    let next_copy = if place.is_plain_local()
                        && !borrowed.contains(&place.local)
                        && is_int(place.local)
                    {
                        match rvalue {
                            Rvalue::Use(op) => plain(op).and_then(|src| {
                                if !borrowed.contains(&src)
                                    && is_int(src)
                                    && f.locals[src.index()].ty == f.locals[li].ty
                                {
                                    let root = copy_of[src.index()].unwrap_or(src);
                                    (root != place.local).then_some(root)
                                } else {
                                    None
                                }
                            }),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let next_pred = if place.is_plain_local() && !borrowed.contains(&place.local) {
                        match rvalue {
                            Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs } => {
                                plain(lhs).zip(plain(rhs)).and_then(|(xl, rl)| {
                                    let xl = copy_of[xl.index()].unwrap_or(xl);
                                    let rl = copy_of[rl.index()].unwrap_or(rl);
                                    if xl != rl
                                        && !borrowed.contains(&xl)
                                        && !borrowed.contains(&rl)
                                        && is_int(xl)
                                        && f.locals[xl.index()].ty == f.locals[rl.index()].ty
                                    {
                                        Some((xl, rl))
                                    } else {
                                        None
                                    }
                                })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    kill(place.local, &mut lt, &mut preds, &mut copy_of);
                    copy_of[li] = next_copy;
                    preds[li] = next_pred;
                }
                Statement::Swap { a, b, .. } => {
                    kill(a.local, &mut lt, &mut preds, &mut copy_of);
                    kill(b.local, &mut lt, &mut preds, &mut copy_of);
                }
                Statement::Drop { place, .. } => {
                    kill(place.local, &mut lt, &mut preds, &mut copy_of);
                }
                Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } => {
                    kill(*local, &mut lt, &mut preds, &mut copy_of);
                }
                Statement::Nop { .. }
                | Statement::Print { .. }
                | Statement::WriteGlobal { .. }
                | Statement::Assert { .. } => {}
                _ => {
                    lt.clear();
                    preds.fill(None);
                    copy_of.fill(None);
                }
            }
        }
        let mut push = |t: BlockId, edge: BTreeSet<(LocalId, LocalId)>| {
            let ti = t.index();
            if ti >= nblocks {
                return;
            }
            match &mut in_lt[ti] {
                None => {
                    in_lt[ti] = Some(edge);
                    q.push_back(t);
                }
                Some(prev) => {
                    let before_len = prev.len();
                    prev.retain(|pair| edge.contains(pair));
                    if prev.len() != before_len {
                        q.push_back(t);
                    }
                }
            }
        };
        match &bb.terminator {
            Terminator::Goto(t) => push(*t, lt),
            Terminator::Branch { cond, then_block, else_block, .. } => {
                let mut t_lt = lt.clone();
                if let Some(cid) = plain(cond) {
                    if let Some((xl, rl)) = preds[cid.index()] {
                        let mut lhs_group = vec![xl];
                        let mut rhs_group = vec![rl];
                        for (ci, root) in copy_of.iter().enumerate() {
                            if *root == Some(xl) {
                                lhs_group.push(LocalId(ci as u32));
                            } else if *root == Some(rl) {
                                rhs_group.push(LocalId(ci as u32));
                            }
                        }
                        for &a in &lhs_group {
                            for &b in &rhs_group {
                                if a != b {
                                    t_lt.insert((a, b));
                                }
                            }
                        }
                    }
                }
                push(*then_block, t_lt);
                push(*else_block, lt);
            }
            Terminator::SwitchInt { targets, otherwise, .. } => {
                for (_, tb) in targets {
                    push(*tb, lt.clone());
                }
                push(*otherwise, lt);
            }
            Terminator::Call { dst, next, .. } => {
                if let Some(d) = dst {
                    kill(d.local, &mut lt, &mut preds, &mut copy_of);
                }
                for &bl in &borrowed {
                    kill(bl, &mut lt, &mut preds, &mut copy_of);
                }
                push(*next, lt);
            }
            Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
    in_lt
}

/// Computes live-in locals for each block of `f`.
pub(super) fn compute_live_in(f: &Function) -> Vec<BTreeSet<LocalId>> {
    let n = f.blocks.len();
    let add_place = |p: &Place, s: &mut BTreeSet<LocalId>| {
        s.insert(p.local);
        for pr in &p.projections {
            if let Projection::Index(idx) = pr {
                s.insert(*idx);
            }
        }
    };
    let add_op = |op: &Operand, s: &mut BTreeSet<LocalId>| {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            add_place(p, s);
        }
    };
    let mut uses = vec![BTreeSet::new(); n];
    let mut defs = vec![BTreeSet::new(); n];
    for (bi, bb) in f.blocks.iter().enumerate() {
        let mut u = BTreeSet::new();
        let mut d = BTreeSet::new();
        for stmt in &bb.stmts {
            let mut su = BTreeSet::new();
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if !place.is_plain_local() {
                        add_place(place, &mut su);
                    }
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. }
                        | Rvalue::HandleParts(op)
                        | Rvalue::Alloc { count: op, .. } => add_op(op, &mut su),
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            add_op(lhs, &mut su);
                            add_op(rhs, &mut su);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for o in operands {
                                add_op(o, &mut su);
                            }
                        }
                        Rvalue::SliceOffset { base, sub } => {
                            add_place(base, &mut su);
                            add_place(sub, &mut su);
                        }
                        Rvalue::Borrow { place: p, .. }
                        | Rvalue::EnumTag(p)
                        | Rvalue::Len(p)
                        | Rvalue::TableLen { table: p }
                        | Rvalue::BufferCapacity { table: p }
                        | Rvalue::TableMetric { table: p, .. }
                        | Rvalue::BufferView { table: p, .. }
                        | Rvalue::FreezeBuffer { table: p }
                        | Rvalue::ColumnsLen { columns: p }
                        | Rvalue::ColumnsCap { columns: p }
                        | Rvalue::ColumnsProject { columns: p, .. }
                        | Rvalue::ColumnsViewLen { view: p }
                        | Rvalue::ColumnsViewField { view: p, .. }
                        | Rvalue::TableIntoColumns { table: p }
                        | Rvalue::ColumnsIntoTable { columns: p, .. } => add_place(p, &mut su),
                        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
                    }
                    for x in su {
                        if !d.contains(&x) {
                            u.insert(x);
                        }
                    }
                    if place.is_plain_local() {
                        d.insert(place.local);
                    }
                    continue;
                }
                Statement::WriteGlobal { value: op, .. }
                | Statement::Assert { cond: op, .. }
                | Statement::TableReserve { additional: op, .. }
                | Statement::ColumnsReserve { additional: op, .. }
                | Statement::ColumnsPush { value: op, .. }
                | Statement::TableRemove { handle: op, .. }
                | Statement::TableSwapRemove { handle: op, .. }
                | Statement::TableTake { handle: op, .. }
                | Statement::ColumnsRemove { index: op, .. }
                | Statement::ColumnsSwapRemove { index: op, .. } => add_op(op, &mut su),
                Statement::Print { value: Some(op), .. } => add_op(op, &mut su),
                Statement::TableSet { handle: a, value: b, .. }
                | Statement::TableSetAt { dense_index: a, value: b, .. }
                | Statement::ColumnsSetAt { index: a, value: b, .. } => {
                    add_op(a, &mut su);
                    add_op(b, &mut su);
                }
                Statement::Swap { a, b, .. } => {
                    add_place(a, &mut su);
                    add_place(b, &mut su);
                }
                Statement::Drop { place, .. } => add_place(place, &mut su),
                Statement::CapabilityCall { args, .. } => {
                    for a in args {
                        add_op(a, &mut su);
                    }
                }
                Statement::TableRetainMut { table, extra_args, .. }
                | Statement::TableForEachPairMut { table, extra_args, .. } => {
                    add_place(table, &mut su);
                    for a in extra_args {
                        add_op(a, &mut su);
                    }
                }
                Statement::ColumnsRetainMut { columns, extra_args, .. } => {
                    add_place(columns, &mut su);
                    for a in extra_args {
                        add_op(a, &mut su);
                    }
                }
                Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
                    add_place(table, &mut su);
                    add_op(handle_a, &mut su);
                    add_op(handle_b, &mut su);
                    for a in extra_args {
                        add_op(a, &mut su);
                    }
                }
                Statement::ColumnsWithAt { columns, index, extra_args, .. } => {
                    add_place(columns, &mut su);
                    add_op(index, &mut su);
                    for a in extra_args {
                        add_op(a, &mut su);
                    }
                }
                Statement::Print { value: None, .. }
                | Statement::ColumnsClear { .. }
                | Statement::ColumnsPop { .. }
                | Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. } => {}
            }
            for x in su {
                if !d.contains(&x) {
                    u.insert(x);
                }
            }
        }
        let mut tu = BTreeSet::new();
        match &bb.terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => add_op(cond, &mut tu),
            Terminator::Call { callee, args, .. } => {
                add_op(callee, &mut tu);
                for a in args {
                    add_op(a, &mut tu);
                }
            }
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
        for x in tu {
            if !d.contains(&x) {
                u.insert(x);
            }
        }
        uses[bi] = u;
        defs[bi] = d;
    }
    let block_index_by_id: BTreeMap<BlockId, usize> = f
        .blocks
        .iter()
        .enumerate()
        .map(|(i, bb)| (bb.id, i))
        .collect();
    let mut live_in = uses.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..n).rev() {
            let mut out = BTreeSet::new();
            for s in f.blocks[bi].terminator.successors() {
                if let Some(li) = live_in.get(s.index()) {
                    out.extend(li.iter().copied());
                }
            }
            if let Some(cleanups) = f.call_cleanup.get(&f.blocks[bi].id) {
                for &(lid, _) in cleanups {
                    out.insert(lid);
                }
            }
            if let Some(cleanup_bid) = f.trap_cleanup.get(&f.blocks[bi].id) {
                if let Some(&ci) = block_index_by_id.get(cleanup_bid) {
                    out.extend(live_in[ci].iter().copied());
                }
            }
            let mut next = uses[bi].clone();
            for &x in &out {
                if !defs[bi].contains(&x) {
                    next.insert(x);
                }
            }
            if next != live_in[bi] {
                live_in[bi] = next;
                changed = true;
            }
        }
    }
    live_in
}
