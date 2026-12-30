use super::*;

pub(super) fn compute_len_nz_edges(
    f: &Function,
    invariant: &[bool],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> HashMap<(u32, u32), Vec<LocalId>> {
    let mut out: HashMap<(u32, u32), Vec<LocalId>> = HashMap::new();
    for b in &f.blocks {
        let Terminator::Branch { cond, then_block, else_block, .. } = &b.terminator else {
            continue;
        };
        let (Operand::Copy(cp) | Operand::Move(cp)) = cond else {
            continue;
        };
        if !cp.is_plain_local() || then_block == else_block || fn_mut_borrowed.contains(&cp.local) {
            continue;
        }
        let mut len_tmps: HashMap<LocalId, LocalId> = HashMap::new();
        let mut pending_hit: Option<(u32, LocalId)> = None;
        for s in &b.stmts {
            if let Some(bl) = stmt_borrows_mut_local(s) {
                len_tmps.remove(&bl);
                if bl == cp.local {
                    pending_hit = None;
                }
            }
            if let Statement::Assign { place, rvalue, .. } = s {
                if place.local == cp.local {
                    pending_hit = None;
                }
                if !place.is_plain_local() || fn_mut_borrowed.contains(&place.local) {
                    len_tmps.remove(&place.local);
                    continue;
                }
                match rvalue {
                    Rvalue::Len(sp)
                        if sp.is_plain_local()
                            && invariant.get(sp.local.index()).copied().unwrap_or(false) =>
                    {
                        len_tmps.insert(place.local, sp.local);
                    }
                    Rvalue::Cast {
                        kind: slime_mir::CastKind::U32ToU64,
                        operand: Operand::Copy(sp) | Operand::Move(sp),
                    } if sp.is_plain_local() && len_tmps.contains_key(&sp.local) => {
                        let slid = len_tmps[&sp.local];
                        len_tmps.insert(place.local, slid);
                    }
                    Rvalue::Use(Operand::Copy(sp) | Operand::Move(sp)) if sp.is_plain_local() => {
                        if let Some(&slid) = len_tmps.get(&sp.local) {
                            len_tmps.insert(place.local, slid);
                        } else {
                            len_tmps.remove(&place.local);
                        }
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } if place.local == cp.local => {
                        let len_of = |o: &Operand| match o {
                            Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                                len_tmps.get(&p.local).copied()
                            }
                            _ => None,
                        };
                        let is_zero = |o: &Operand| {
                            matches!(o, Operand::Const(ConstValue::U32(0) | ConstValue::U64(0)))
                        };
                        let is_uns = |o: &Operand| match o {
                            Operand::Copy(p) | Operand::Move(p) if p.is_plain_local() => {
                                is_unsigned_idx_ty(&f.locals[p.local.index()].ty)
                            }
                            Operand::Const(ConstValue::U32(_) | ConstValue::U64(_)) => true,
                            _ => false,
                        };
                        pending_hit = match op {
                            BinOp::Lt if is_uns(lhs) => len_of(rhs).map(|s| (then_block.0, s)),
                            BinOp::Gt if is_uns(rhs) => len_of(lhs).map(|s| (then_block.0, s)),
                            BinOp::Ne if is_zero(rhs) => len_of(lhs).map(|s| (then_block.0, s)),
                            BinOp::Ne if is_zero(lhs) => len_of(rhs).map(|s| (then_block.0, s)),
                            BinOp::Eq if is_zero(rhs) => len_of(lhs).map(|s| (else_block.0, s)),
                            BinOp::Eq if is_zero(lhs) => len_of(rhs).map(|s| (else_block.0, s)),
                            _ => None,
                        };
                        len_tmps.remove(&place.local);
                    }
                    _ => {
                        len_tmps.remove(&place.local);
                    }
                }
            } else {
                for_each_stmt_written_local(s, |wl| {
                    len_tmps.remove(&wl);
                    if wl == cp.local {
                        pending_hit = None;
                    }
                });
            }
        }
        if let Some((dst, slid)) = pending_hit {
            out.entry((b.id.0, dst)).or_default().push(slid);
        }
    }
    out
}

pub(super) fn entry_le_inv_slice_len(
    f: &Function,
    pre: usize,
    preds: &[Vec<usize>],
    fn_mut_borrowed: &HashSet<LocalId>,
    x: LocalId,
    slice_local: LocalId,
) -> bool {
    let mut cur_x = x;
    let mut cur_bb = pre;
    let mut visited: HashSet<usize> = HashSet::new();
    for _ in 0..6 {
        if !visited.insert(cur_bb) || fn_mut_borrowed.contains(&cur_x) {
            return false;
        }
        let b = &f.blocks[cur_bb];
        let mut resolved_zero = false;
        let mut invalidated = false;
        for s in b.stmts.iter().rev() {
            if stmt_borrows_mut(s, cur_x) {
                return false;
            }
            let mut wrote_cur_x = false;
            for_each_stmt_written_local(s, |wl| {
                if wl == cur_x {
                    wrote_cur_x = true;
                }
            });
            if wrote_cur_x {
                match s {
                    Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))),
                        ..
                    } if place.is_plain_local() => {
                        resolved_zero = true;
                        break;
                    }
                    Statement::Assign {
                        place,
                        rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                        ..
                    } if place.is_plain_local()
                        && src.is_plain_local()
                        && !fn_mut_borrowed.contains(&src.local) =>
                    {
                        cur_x = src.local;
                    }
                    _ => {
                        invalidated = true;
                        break;
                    }
                }
            }
        }
        if resolved_zero {
            return true;
        }
        if invalidated || preds[cur_bb].len() != 1 {
            return false;
        }
        let p = preds[cur_bb][0];
        let pb = &f.blocks[p];
        if matches!(&pb.terminator, Terminator::Call { dst: Some(d), .. } if d.local == cur_x) {
            return false;
        }
        let cur_id = b.id.0;
        if let Terminator::Branch { cond, then_block, else_block, .. } = &pb.terminator {
            let (Operand::Copy(cp) | Operand::Move(cp)) = cond else {
                return false;
            };
            if cp.is_plain_local() && !fn_mut_borrowed.contains(&cp.local) {
                let is_then = then_block.0 == cur_id && else_block.0 != cur_id;
                if is_then {
                    // Single forward pass so `cp` only matches `len_tmps` live at `cp`'s write,
                    // and any later write/borrow/drop of `cp` or `cur_x` clears `matched`.
                    let mut len_tmps: HashSet<LocalId> = HashSet::new();
                    let mut matched = false;
                    for s in &pb.stmts {
                        if let Some(bl) = stmt_borrows_mut_local(s) {
                            len_tmps.remove(&bl);
                            if bl == cur_x || bl == cp.local {
                                matched = false;
                            }
                        }
                        if let Statement::Assign { place, rvalue, .. } = s {
                            if place.local == cp.local {
                                matched = if place.is_plain_local() && place.local != cur_x {
                                    match rvalue {
                                        Rvalue::BinaryOp { op, lhs, rhs } => {
                                            let pl = |o: &Operand| match o {
                                                Operand::Copy(q) | Operand::Move(q)
                                                    if q.is_plain_local() =>
                                                {
                                                    Some(q.local)
                                                }
                                                _ => None,
                                            };
                                            matches!(
                                                (op, pl(lhs), pl(rhs)),
                                                (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                                    if a == cur_x && len_tmps.contains(&c)
                                            ) || matches!(
                                                (op, pl(lhs), pl(rhs)),
                                                (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                                    if len_tmps.contains(&a) && c == cur_x
                                            )
                                        }
                                        _ => false,
                                    }
                                } else {
                                    false
                                };
                            }
                            if place.local == cur_x {
                                matched = false;
                            }
                            if !place.is_plain_local() || fn_mut_borrowed.contains(&place.local) {
                                len_tmps.remove(&place.local);
                            } else {
                                match rvalue {
                                    Rvalue::Len(sp)
                                        if sp.is_plain_local() && sp.local == slice_local =>
                                    {
                                        len_tmps.insert(place.local);
                                    }
                                    Rvalue::Cast {
                                        kind: slime_mir::CastKind::U32ToU64,
                                        operand: Operand::Copy(sp) | Operand::Move(sp),
                                    } if sp.is_plain_local() && len_tmps.contains(&sp.local) => {
                                        len_tmps.insert(place.local);
                                    }
                                    Rvalue::Use(Operand::Copy(sp) | Operand::Move(sp))
                                        if sp.is_plain_local() && len_tmps.contains(&sp.local) =>
                                    {
                                        len_tmps.insert(place.local);
                                    }
                                    _ => {
                                        len_tmps.remove(&place.local);
                                    }
                                }
                            }
                        } else {
                            for_each_stmt_written_local(s, |wl| {
                                len_tmps.remove(&wl);
                                if wl == cur_x || wl == cp.local {
                                    matched = false;
                                }
                            });
                        }
                    }
                    if matched {
                        return true;
                    }
                }
            }
        }
        cur_bb = p;
    }
    false
}

pub(super) fn block_succs(term: &Terminator, idx_map: &HashMap<u32, usize>) -> Vec<usize> {
    let push = |id: u32, out: &mut Vec<usize>| {
        if let Some(&i) = idx_map.get(&id) {
            out.push(i);
        }
    };
    let mut out = Vec::new();
    match term {
        Terminator::Goto(b) => push(b.0, &mut out),
        Terminator::Branch { then_block, else_block, .. } => {
            push(then_block.0, &mut out);
            push(else_block.0, &mut out);
        }
        Terminator::SwitchInt { targets, otherwise, .. } => {
            for (_, b) in targets {
                push(b.0, &mut out);
            }
            push(otherwise.0, &mut out);
        }
        Terminator::Call { next, .. } => push(next.0, &mut out),
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
    }
    out
}

pub(super) fn compute_idom(f: &Function, idx_map: &HashMap<u32, usize>) -> Vec<Option<usize>> {
    let n = f.blocks.len();
    let Some(&entry) = idx_map.get(&f.entry_block.0) else {
        return vec![None; n];
    };
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| block_succs(&b.terminator, idx_map))
        .collect();
    let mut preds = vec![Vec::new(); n];
    for (u, list) in succs.iter().enumerate() {
        for &v in list {
            preds[v].push(u);
        }
    }
    // Iterative DFS postorder -> reverse postorder.
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    let mut stack = vec![(entry, 0usize)];
    visited[entry] = true;
    while let Some((u, next_i)) = stack.last_mut() {
        let u = *u;
        if *next_i < succs[u].len() {
            let v = succs[u][*next_i];
            *next_i += 1;
            if !visited[v] {
                visited[v] = true;
                stack.push((v, 0));
            }
        } else {
            postorder.push(u);
            stack.pop();
        }
    }
    let mut rpo = postorder;
    rpo.reverse();
    let mut rpo_rank = vec![usize::MAX; n];
    for (rank, &b) in rpo.iter().enumerate() {
        rpo_rank[b] = rank;
    }

    let mut idom = vec![None; n];
    idom[entry] = Some(entry);
    let intersect = |idom: &[Option<usize>], mut a: usize, mut b: usize| -> usize {
        while a != b {
            while rpo_rank[a] > rpo_rank[b] {
                a = idom[a].unwrap_or(entry);
            }
            while rpo_rank[b] > rpo_rank[a] {
                b = idom[b].unwrap_or(entry);
            }
        }
        a
    };
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &rpo {
            if b == entry {
                continue;
            }
            let mut new_idom = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect(&idom, cur, p),
                });
            }
            if new_idom != idom[b] {
                idom[b] = new_idom;
                changed = true;
            }
        }
    }
    idom
}
