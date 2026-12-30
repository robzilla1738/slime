use super::*;

pub(super) fn compute_loop_bound_plans(
    m: &Module,
    f: &Function,
    idx_map: &HashMap<u32, usize>,
    idom: &[Option<usize>],
    invariant: &[bool],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> Vec<LoopBoundPlan> {
    let n = f.blocks.len();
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

    let mut claimed: HashSet<u32> = HashSet::new();
    let mut plans = Vec::new();

    for h in 0..n {
        if idom[h].is_none() {
            continue;
        }
        let backedges: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| dominates_idx(idom, h, p))
            .collect();
        if backedges.is_empty() {
            continue;
        }
        let external_preds: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| !dominates_idx(idom, h, p) && idom[p].is_some())
            .collect();
        if external_preds.len() != 1 {
            continue;
        }
        let pre = external_preds[0];
        let pre_id = f.blocks[pre].id.0;
        let h_id = f.blocks[h].id.0;

        // Gather the natural loop body via reverse DFS from backedges stopping at `h`.
        let mut loop_set = HashSet::new();
        loop_set.insert(h);
        let mut stack = Vec::new();
        for be in backedges {
            if loop_set.insert(be) {
                stack.push(be);
            }
        }
        while let Some(cur) = stack.pop() {
            for &p in &preds[cur] {
                if loop_set.insert(p) {
                    stack.push(p);
                }
            }
        }
        let block_ids: HashSet<u32> = loop_set.iter().map(|&bi| f.blocks[bi].id.0).collect();
        if block_ids.iter().any(|id| claimed.contains(id)) || claimed.contains(&pre_id) {
            continue;
        }
        // Reject loops with any external entry into a non-header block.
        let single_entry = loop_set.iter().all(|&bi| {
            bi == h || preds[bi].iter().all(|p| loop_set.contains(p))
        });
        if !single_entry {
            continue;
        }

        // Header must be a pure `idx < limit` branch.
        let h_block = &f.blocks[h];
        let Terminator::Branch { cond, then_block, else_block, .. } = &h_block.terminator else {
            continue;
        };
        let (Operand::Copy(cond_p) | Operand::Move(cond_p)) = cond else {
            continue;
        };
        if !cond_p.is_plain_local() {
            continue;
        }
        let Some(&body_idx) = idx_map.get(&then_block.0) else {
            continue;
        };
        if !loop_set.contains(&body_idx) || idx_map.get(&else_block.0).is_some_and(|e| loop_set.contains(e)) {
            continue;
        }
        if preds[body_idx].len() != 1 || preds[body_idx][0] != h {
            continue;
        }
        let mut header_pure = true;
        let mut cmp_pair = None;
        for s in &h_block.stmts {
            match s {
                Statement::Assign { place, rvalue, .. } if place.is_plain_local() => match rvalue {
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs } if place.local == cond_p.local => {
                        let (
                            Operand::Copy(lp) | Operand::Move(lp),
                            Operand::Copy(rp) | Operand::Move(rp),
                        ) = (lhs, rhs)
                        else {
                            header_pure = false;
                            break;
                        };
                        if lp.is_plain_local() && rp.is_plain_local() {
                            cmp_pair = Some((lp.local, rp.local));
                        } else {
                            header_pure = false;
                        }
                    }
                    Rvalue::Use(Operand::Copy(p) | Operand::Move(p)) if p.is_plain_local() => {}
                    _ => {
                        header_pure = false;
                        break;
                    }
                },
                _ => {
                    header_pure = false;
                    break;
                }
            }
        }
        let Some((idx_local, limit_local)) = cmp_pair.filter(|_| header_pure) else {
            continue;
        };
        if idx_local == limit_local
            || !is_unsigned_idx_ty(&f.locals[idx_local.index()].ty)
            || f.locals[idx_local.index()].ty != f.locals[limit_local.index()].ty
        {
            continue;
        }

        // Verify `limit_local` is loop-invariant and `idx_local` only steps by `+1`.
        let mut valid_loop = true;
        let mut write_counts: HashMap<LocalId, usize> = HashMap::new();
        let mut inc_tmps: HashSet<LocalId> = HashSet::new();
        for &bi in &loop_set {
            let b = &f.blocks[bi];
            for s in &b.stmts {
                if stmt_borrows_mut(s, limit_local) || stmt_borrows_mut(s, idx_local) {
                    valid_loop = false;
                    break;
                }
                if let Statement::Assign { place, rvalue, .. } = s {
                    if place.is_plain_local() {
                        *write_counts.entry(place.local).or_insert(0) += 1;
                    }
                    if place_writes_local(place, limit_local) {
                        valid_loop = false;
                        break;
                    }
                    if is_plus_one_rvalue(rvalue, idx_local) && place.is_plain_local() {
                        if place.local != idx_local {
                            inc_tmps.insert(place.local);
                        }
                    } else if place_writes_local(place, idx_local) {
                        let ok_tmp = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() && inc_tmps.contains(&p.local)
                        );
                        if !ok_tmp {
                            valid_loop = false;
                            break;
                        }
                    }
                } else {
                    for_each_stmt_written_local(s, |wl| {
                        if wl == limit_local || wl == idx_local {
                            valid_loop = false;
                        }
                        *write_counts.entry(wl).or_insert(0) += 1;
                    });
                }
            }
            if let Terminator::Call { dst: Some(d), .. } = &b.terminator {
                if d.local == limit_local || d.local == idx_local {
                    valid_loop = false;
                }
                if d.is_plain_local() {
                    *write_counts.entry(d.local).or_insert(0) += 1;
                }
            }
            if !valid_loop {
                break;
            }
        }
        // Reject indirect `tmp = idx + 1` temps that are written more than once.
        if !valid_loop || inc_tmps.iter().any(|t| write_counts.get(t).copied().unwrap_or(0) != 1) {
            continue;
        }
        // Also verify every `inc_tmp` is only copied from `idx + 1` before `idx` changes.
        let mut idx_mut_blocks: HashSet<usize> = HashSet::new();
        for &bi in &loop_set {
            if f.blocks[bi].stmts.iter().any(|s| {
                matches!(s, Statement::Assign { place, .. } if place_writes_local(place, idx_local))
            }) {
                idx_mut_blocks.insert(bi);
            }
        }
        // Check reachability from `body_idx` without crossing an `idx_local` mutation block.
        let mut pre_inc: HashSet<usize> = HashSet::new();
        let mut q = vec![body_idx];
        while let Some(cur) = q.pop() {
            if !pre_inc.insert(cur) || idx_mut_blocks.contains(&cur) {
                continue;
            }
            for &nx in &succs[cur] {
                if nx != h && loop_set.contains(&nx) {
                    q.push(nx);
                }
            }
        }

        // Track locals guaranteed equal to pre-increment `idx_local` (defined in `body_idx`
        // before any mutation of `idx_local`, written exactly once in `loop_set`, never borrowed).
        let mut bounded: HashSet<LocalId> = HashSet::new();
        bounded.insert(idx_local);
        let mut body_bounded_defs: HashSet<LocalId> = HashSet::new();
        let mut seen_idx_mut_in_body = false;
        let body_b = &f.blocks[body_idx];
        for s in &body_b.stmts {
            if let Statement::Assign { place, rvalue, .. } = s {
                if place_writes_local(place, idx_local) {
                    seen_idx_mut_in_body = true;
                    continue;
                }
                if !seen_idx_mut_in_body && place.is_plain_local() {
                    if let Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) = rvalue {
                        if src.is_plain_local()
                            && bounded.contains(&src.local)
                            && write_counts.get(&place.local).copied().unwrap_or(0) == 1
                            && f.locals[place.local.index()].ty == f.locals[idx_local.index()].ty
                        {
                            let borrowed = loop_set.iter().any(|&bi| {
                                f.blocks[bi].stmts.iter().any(|st| stmt_borrows_mut(st, place.local))
                            });
                            if !borrowed {
                                bounded.insert(place.local);
                                body_bounded_defs.insert(place.local);
                            }
                        }
                    }
                }
            }
        }

        // Collect all proven-in-bounds slice index sites `(block_id, stmt_index)`.
        let mut slices: Vec<LocalId> = Vec::new();
        let mut fast_sites: HashSet<(u32, usize)> = HashSet::new();
        let is_inv_slice = |lid: LocalId| invariant.get(lid.index()).copied().unwrap_or(false);
        let place_slice_bounded = |p: &Place, can_use_idx: bool| -> Option<LocalId> {
            let (slice_lid, idx_lid) = match p.projections.as_slice() {
                [Projection::Index(i)] => (p.local, *i),
                [Projection::Deref, Projection::Index(i)] => (p.local, *i),
                _ => return None,
            };
            if !is_inv_slice(slice_lid) {
                return None;
            }
            let slice_ty = match &f.locals[slice_lid.index()].ty {
                Type::Slice { elem, .. } => Some(elem.as_ref()),
                Type::Ref { inner, .. } => match inner.as_ref() {
                    Type::Slice { elem, .. } => Some(elem.as_ref()),
                    _ => None,
                },
                _ => None,
            };
            let elem_ty = slice_ty?;
            if m.adapted_slice_elements.contains(elem_ty) {
                return None;
            }
            if body_bounded_defs.contains(&idx_lid) || (idx_lid == idx_local && can_use_idx) {
                Some(slice_lid)
            } else {
                None
            }
        };

        for &bi in &loop_set {
            if bi == h || !pre_inc.contains(&bi) {
                continue;
            }
            let b = &f.blocks[bi];
            let mut mutated_here = false;
            for (si, s) in b.stmts.iter().enumerate() {
                let mut hit = None;
                if let Statement::Assign { place, rvalue, .. } = s {
                    // Only elide bounds checks when the whole statement touches a
                    // single proven-bounded slice-indexed place (`fast_sites` is per stmt).
                    let place_has_idx = place.projections.iter().any(|p| matches!(p, Projection::Index(_)));
                    let mut found: Option<LocalId> = None;
                    let mut ok = true;
                    if place_has_idx {
                        match place_slice_bounded(place, !mutated_here) {
                            Some(slid) => found = Some(slid),
                            None => ok = false,
                        }
                    }
                    let mut check_op = |op: &Operand| {
                        if let Operand::Copy(src) | Operand::Move(src) = op {
                            let has_idx = src.projections.iter().any(|p| matches!(p, Projection::Index(_)));
                            if has_idx {
                                match (found, place_slice_bounded(src, !mutated_here)) {
                                    (None, Some(slid)) => found = Some(slid),
                                    _ => ok = false,
                                }
                            }
                        }
                    };
                    match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::UnaryOp { operand: op, .. } => check_op(op),
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            check_op(lhs);
                            check_op(rhs);
                        }
                        _ => ok = false,
                    }
                    if ok {
                        hit = found;
                    }
                    if place_writes_local(place, idx_local) {
                        mutated_here = true;
                    }
                }
                if let Some(slid) = hit {
                    if !slices.contains(&slid) {
                        slices.push(slid);
                    }
                    fast_sites.insert((b.id.0, si));
                }
            }
        }

        if slices.is_empty() || fast_sites.is_empty() {
            continue;
        }
        let mut exit_bounded_locals: HashMap<u32, Vec<LocalId>> = HashMap::new();
        let mut exit_le_locals: HashMap<u32, Vec<LocalId>> = HashMap::new();
        let lim_ty = &f.locals[limit_local.index()].ty;
        if matches!(lim_ty, Type::U32 | Type::U64) {
            let mut exit_preds: HashMap<u32, Vec<usize>> = HashMap::new();
            for &bi in &loop_set {
                let mut push = |tb: u32| {
                    if !block_ids.contains(&tb) {
                        exit_preds.entry(tb).or_default().push(bi);
                    }
                };
                match &f.blocks[bi].terminator {
                    Terminator::Goto(t) => push(t.0),
                    Terminator::Branch { then_block, else_block, .. } => {
                        push(then_block.0);
                        push(else_block.0);
                    }
                    Terminator::SwitchInt { targets, otherwise, .. } => {
                        for (_, t) in targets {
                            push(t.0);
                        }
                        push(otherwise.0);
                    }
                    Terminator::Call { next, .. } => push(next.0),
                    Terminator::Return { .. }
                    | Terminator::Trap { .. }
                    | Terminator::Unreachable { .. } => {}
                }
            }
            let idx_entry_le =
                entry_le_limit(f, pre, &preds, fn_mut_borrowed, idx_local, limit_local);
            let mut le_candidates: Vec<LocalId> = Vec::new();
            if idx_entry_le {
                le_candidates.push(idx_local);
            }
            for cand in &f.locals {
                let lid = cand.id;
                if lid == idx_local || lid == limit_local || cand.ty != *lim_ty {
                    continue;
                }
                if !entry_le_limit(f, pre, &preds, fn_mut_borrowed, lid, limit_local) {
                    continue;
                }
                let mut acc_ok = true;
                for &bi in &loop_set {
                    let b = &f.blocks[bi];
                    let mut idx_mutated = false;
                    for s in &b.stmts {
                        if stmt_borrows_mut(s, lid) {
                            acc_ok = false;
                            break;
                        }
                        if let Statement::Assign { place, rvalue, .. } = s {
                            if place_writes_local(place, lid) {
                                let rhs_ok = matches!(
                                    rvalue,
                                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                        if src.is_plain_local()
                                            && (src.local == limit_local
                                                || body_bounded_defs.contains(&src.local)
                                                || (src.local == idx_local
                                                    && pre_inc.contains(&bi)
                                                    && !idx_mutated))
                                );
                                if !rhs_ok {
                                    acc_ok = false;
                                    break;
                                }
                            }
                            if place_writes_local(place, idx_local) {
                                idx_mutated = true;
                            }
                        } else {
                            for_each_stmt_written_local(s, |wl| {
                                if wl == lid {
                                    acc_ok = false;
                                }
                            });
                        }
                    }
                    if matches!(&b.terminator, Terminator::Call { dst: Some(d), .. } if d.local == lid) {
                        acc_ok = false;
                    }
                    if !acc_ok {
                        break;
                    }
                }
                if acc_ok {
                    le_candidates.push(lid);
                }
            }
            le_candidates.sort_by_key(|l| l.0);
            for (ebb, preds) in exit_preds {
                let all_pre_inc = !body_bounded_defs.is_empty()
                    && preds.iter().all(|&bi| pre_inc.contains(&bi) && bi != h && bi != body_idx);
                if all_pre_inc {
                    let mut lids: Vec<LocalId> = body_bounded_defs
                        .iter()
                        .copied()
                        .filter(|lid| f.locals[lid.index()].ty == *lim_ty)
                        .collect();
                    lids.sort_by_key(|l| l.0);
                    if !lids.is_empty() {
                        exit_bounded_locals.insert(ebb, lids);
                    }
                }
                let idx_pre_inc_exit = preds
                    .iter()
                    .all(|&bi| (pre_inc.contains(&bi) && bi != h && bi != body_idx) || bi == h);
                let mut le_lids = Vec::new();
                for &lid in &le_candidates {
                    if lid == idx_local && !idx_pre_inc_exit {
                        continue;
                    }
                    le_lids.push(lid);
                }
                if !le_lids.is_empty() {
                    exit_le_locals.insert(ebb, le_lids);
                }
            }
        }
        slices.sort_by_key(|l| l.0);
        claimed.extend(block_ids.iter().copied());
        plans.push(LoopBoundPlan {
            preheader: pre_id,
            header: h_id,
            blocks: block_ids,
            limit_local,
            slices,
            fast_sites,
            exit_bounded_locals,
            exit_le_locals,
        });
    }
    plans
}

/// Returns `true` when `x <= limit` is statically guaranteed on exit from `pre`
/// (assuming `limit` is unchanged): either `x` and `limit` share a copy-alias
/// root, `x` is assigned `0`, or `x` aliases a local proven `< limit` /
/// `<= limit` (including checked unsigned `limit - x`) on a dominating
/// single-predecessor branch into `pre`.
pub(super) fn entry_le_limit(
    f: &Function,
    pre: usize,
    preds: &[Vec<usize>],
    fn_mut_borrowed: &HashSet<LocalId>,
    x: LocalId,
    limit: LocalId,
) -> bool {
    if x == limit {
        return true;
    }
    let lim_ty = &f.locals[limit.index()].ty;
    let is_plain_same_ty = |l: LocalId| f.locals[l.index()].ty == *lim_ty;
    // Check whether `x` and `limit` hold the exact same value (or `x == 0`) at exit
    // from `pre` via forward local value numbering (handles `comma = end; lim = end`
    // regardless of statement order). Any mut-borrowed, dropped, or indirectly-written
    // local is poisoned and never shares a value id or equals constant zero.
    {
        let mut next_id = 1u32; // 0 = constant zero
        let mut vals: HashMap<LocalId, u32> = HashMap::new();
        let mut poisoned: HashSet<LocalId> = fn_mut_borrowed.clone();
        let fresh = |next_id: &mut u32| -> u32 {
            let id = *next_id;
            *next_id += 1;
            id
        };
        let val_of = |l: LocalId,
                      vals: &mut HashMap<LocalId, u32>,
                      poisoned: &HashSet<LocalId>,
                      next_id: &mut u32|
         -> u32 {
            if poisoned.contains(&l) {
                return fresh(next_id);
            }
            *vals.entry(l).or_insert_with(|| fresh(next_id))
        };
        for s in &f.blocks[pre].stmts {
            let borrowed_here = stmt_borrows_mut_local(s);
            if let Statement::Assign { place, rvalue, .. } = s {
                let vid = if place.is_plain_local() {
                    match rvalue {
                        Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))) => 0,
                        Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                            if src.is_plain_local() =>
                        {
                            val_of(src.local, &mut vals, &poisoned, &mut next_id)
                        }
                        _ => fresh(&mut next_id),
                    }
                } else {
                    fresh(&mut next_id)
                };
                if let Some(bl) = borrowed_here {
                    poisoned.insert(bl);
                    vals.remove(&bl);
                }
                if place.is_plain_local() && !poisoned.contains(&place.local) {
                    vals.insert(place.local, vid);
                } else {
                    vals.remove(&place.local);
                }
            } else {
                if let Some(bl) = borrowed_here {
                    poisoned.insert(bl);
                    vals.remove(&bl);
                }
                for_each_stmt_written_local(s, |wl| {
                    vals.remove(&wl);
                });
            }
        }
        if !poisoned.contains(&x) {
            let vx = val_of(x, &mut vals, &poisoned, &mut next_id);
            if vx == 0 {
                return true;
            }
            if !poisoned.contains(&limit) {
                let vl = val_of(limit, &mut vals, &poisoned, &mut next_id);
                if vx == vl {
                    return true;
                }
            }
        }
    }
    // Single joint backward walk tracking `(cur_x, cur_lim)` simultaneously so an
    // alias or comparison/CheckedSub is only ever matched against the exact live values
    // that reach the exit of `pre` without intervening writes or mutable borrows.
    let mut cur_x = x;
    let mut cur_lim = limit;
    let mut lim_valid = !fn_mut_borrowed.contains(&limit) && is_plain_same_ty(limit);
    if fn_mut_borrowed.contains(&x) || !is_plain_same_ty(x) {
        return false;
    }
    let mut cur_bb = pre;
    let mut visited: HashSet<usize> = HashSet::new();
    let mut pending_branch: Option<(LocalId, bool, bool)> = None;
    for _ in 0..5 {
        if !visited.insert(cur_bb) {
            return false;
        }
        let b = &f.blocks[cur_bb];
        let mut cond_live = pending_branch.map(|(c, _, _)| c);
        let (is_then, is_else) = pending_branch.map(|(_, t, e)| (t, e)).unwrap_or((false, false));
        for s in b.stmts.iter().rev() {
            if lim_valid && cur_x == cur_lim {
                return true;
            }
            if let Some(bl) = stmt_borrows_mut_local(s) {
                if bl == cur_x {
                    return false;
                }
                if bl == cur_lim {
                    lim_valid = false;
                }
                if cond_live == Some(bl) {
                    cond_live = None;
                }
            }
            let mut wrote_x_or_lim = false;
            let mut early_ret: Option<bool> = None;
            for_each_stmt_written_local(s, |wl| {
                if early_ret.is_some() {
                    return;
                }
                if cond_live == Some(wl) {
                    let mut next_cond = None;
                    if let Statement::Assign { place, rvalue, .. } = s {
                        if place.is_plain_local()
                            && !fn_mut_borrowed.contains(&wl)
                            && place.local != cur_x
                            && place.local != cur_lim
                        {
                            match rvalue {
                                Rvalue::BinaryOp { op, lhs, rhs } if lim_valid => {
                                    let pl = |o: &Operand| match o {
                                        Operand::Copy(q) | Operand::Move(q)
                                            if q.is_plain_local() =>
                                        {
                                            Some(q.local)
                                        }
                                        _ => None,
                                    };
                                    let matched = match (op, pl(lhs), pl(rhs)) {
                                        (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                            if a == cur_x && c == cur_lim && is_then =>
                                        {
                                            true
                                        }
                                        (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                            if a == cur_lim && c == cur_x && is_then =>
                                        {
                                            true
                                        }
                                        (BinOp::Lt | BinOp::Le, Some(a), Some(c))
                                            if a == cur_lim && c == cur_x && is_else =>
                                        {
                                            true
                                        }
                                        (BinOp::Gt | BinOp::Ge, Some(a), Some(c))
                                            if a == cur_x && c == cur_lim && is_else =>
                                        {
                                            true
                                        }
                                        _ => false,
                                    };
                                    if matched {
                                        early_ret = Some(true);
                                        return;
                                    }
                                }
                                Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                                    if src.is_plain_local()
                                        && !fn_mut_borrowed.contains(&src.local) =>
                                {
                                    next_cond = Some(src.local);
                                }
                                _ => {}
                            }
                        }
                    }
                    cond_live = next_cond;
                }
                if wl == cur_x {
                    wrote_x_or_lim = true;
                    match s {
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0) | ConstValue::U64(0))),
                            ..
                        } if place.is_plain_local() => {
                            early_ret = Some(true);
                            return;
                        }
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                            ..
                        } if place.is_plain_local()
                            && src.is_plain_local()
                            && !fn_mut_borrowed.contains(&src.local)
                            && is_plain_same_ty(src.local) =>
                        {
                            cur_x = src.local;
                            if lim_valid && cur_x == cur_lim {
                                early_ret = Some(true);
                                return;
                            }
                        }
                        _ => {
                            early_ret = Some(false);
                            return;
                        }
                    }
                }
                if wl == cur_lim && lim_valid {
                    wrote_x_or_lim = true;
                    match s {
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::Copy(src) | Operand::Move(src)),
                            ..
                        } if place.is_plain_local()
                            && src.is_plain_local()
                            && !fn_mut_borrowed.contains(&src.local)
                            && is_plain_same_ty(src.local) =>
                        {
                            cur_lim = src.local;
                            if cur_x == cur_lim {
                                early_ret = Some(true);
                            }
                        }
                        _ => lim_valid = false,
                    }
                }
            });
            if let Some(r) = early_ret {
                return r;
            }
            // Checked unsigned `cur_lim - cur_x` succeeding guarantees `cur_x <= cur_lim`
            // only when the subtraction itself does not overwrite `cur_x` or `cur_lim`.
            if !wrote_x_or_lim && lim_valid {
                if let Statement::Assign {
                    rvalue:
                        Rvalue::BinaryOp {
                            op: BinOp::CheckedSub,
                            lhs: Operand::Copy(lp) | Operand::Move(lp),
                            rhs: Operand::Copy(rp) | Operand::Move(rp),
                        },
                    ..
                } = s
                {
                    if lp.is_plain_local()
                        && rp.is_plain_local()
                        && lp.local == cur_lim
                        && rp.local == cur_x
                    {
                        return true;
                    }
                }
            }
        }
        if lim_valid && cur_x == cur_lim {
            return true;
        }
        if preds[cur_bb].len() != 1 {
            return false;
        }
        let p = preds[cur_bb][0];
        let pb = &f.blocks[p];
        if let Terminator::Call { dst: Some(d), .. } = &pb.terminator {
            if d.local == cur_x {
                return false;
            }
            if d.local == cur_lim {
                lim_valid = false;
            }
        }
        let cur_id = b.id.0;
        pending_branch = match &pb.terminator {
            Terminator::Branch { cond, then_block, else_block, .. } => match cond {
                Operand::Copy(cp) | Operand::Move(cp)
                    if cp.is_plain_local() && !fn_mut_borrowed.contains(&cp.local) =>
                {
                    let is_then = then_block.0 == cur_id && else_block.0 != cur_id;
                    let is_else = else_block.0 == cur_id && then_block.0 != cur_id;
                    if is_then || is_else {
                        Some((cp.local, is_then, is_else))
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        cur_bb = p;
    }
    false
}

/// Detects pure single-entry ascending loops of the form `while idx < slice.len()`
/// (where `slice` is invariant and `len` is reloaded/cast inside the header block),
/// recording exit edges where `idx <= slice.len()` is guaranteed.
pub(super) fn compute_inv_len_exits(
    f: &Function,
    idx_map: &HashMap<u32, usize>,
    idom: &[Option<usize>],
    invariant: &[bool],
    existing: &[LoopBoundPlan],
    fn_mut_borrowed: &HashSet<LocalId>,
) -> Vec<InvLenExitPlan> {
    let n = f.blocks.len();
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
    let claimed: HashSet<u32> = existing.iter().flat_map(|p| p.blocks.iter().copied()).collect();
    let mut out = Vec::new();
    for h in 0..n {
        if idom[h].is_none() || claimed.contains(&f.blocks[h].id.0) {
            continue;
        }
        let backedges: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| dominates_idx(idom, h, p))
            .collect();
        if backedges.is_empty() {
            continue;
        }
        let external_preds: Vec<usize> = preds[h]
            .iter()
            .copied()
            .filter(|&p| !dominates_idx(idom, h, p) && idom[p].is_some())
            .collect();
        if external_preds.len() != 1 {
            continue;
        }
        let pre = external_preds[0];
        let Terminator::Branch { cond, then_block, .. } = &f.blocks[h].terminator else {
            continue;
        };
        let (Operand::Copy(cond_p) | Operand::Move(cond_p)) = cond else {
            continue;
        };
        if !cond_p.is_plain_local() {
            continue;
        }
        // Header must derive `limit_local` purely from `Len(inv_slice)` (+ optional U32->U64 cast)
        // and compare `idx_local < limit_local`.
        let mut len_tmps: HashMap<LocalId, LocalId> = HashMap::new();
        let mut cmp_pair = None;
        let mut pure = true;
        for s in &f.blocks[h].stmts {
            match s {
                Statement::Assign { place, rvalue, .. } if place.is_plain_local() => match rvalue {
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
                    Rvalue::BinaryOp { op: BinOp::Lt, lhs, rhs }
                        if place.local == cond_p.local =>
                    {
                        let (
                            Operand::Copy(lp) | Operand::Move(lp),
                            Operand::Copy(rp) | Operand::Move(rp),
                        ) = (lhs, rhs)
                        else {
                            pure = false;
                            break;
                        };
                        if lp.is_plain_local()
                            && rp.is_plain_local()
                            && len_tmps.contains_key(&rp.local)
                        {
                            cmp_pair = Some((lp.local, len_tmps[&rp.local]));
                        } else {
                            pure = false;
                        }
                    }
                    _ => {
                        pure = false;
                        break;
                    }
                },
                _ => {
                    pure = false;
                    break;
                }
            }
        }
        let Some((idx_local, slice_local)) = cmp_pair.filter(|_| pure) else {
            continue;
        };
        if !is_unsigned_idx_ty(&f.locals[idx_local.index()].ty) {
            continue;
        }
        // Gather natural loop body.
        let mut loop_set = HashSet::new();
        loop_set.insert(h);
        let mut stack = Vec::new();
        for be in backedges {
            if loop_set.insert(be) {
                stack.push(be);
            }
        }
        while let Some(cur) = stack.pop() {
            for &p in &preds[cur] {
                if loop_set.insert(p) {
                    stack.push(p);
                }
            }
        }
        let block_ids: HashSet<u32> = loop_set.iter().map(|&bi| f.blocks[bi].id.0).collect();
        let Some(&body_idx) = idx_map.get(&then_block.0) else {
            continue;
        };
        if !loop_set.contains(&body_idx)
            || loop_set
                .iter()
                .any(|&bi| bi != h && preds[bi].iter().any(|p| !loop_set.contains(p)))
        {
            continue;
        }
        // Verify `idx_local` only steps by `+1` and is never borrowed or written by a call.
        let mut valid = true;
        let mut write_counts: HashMap<LocalId, usize> = HashMap::new();
        let mut inc_tmps: HashSet<LocalId> = HashSet::new();
        let mut idx_mut_blocks: HashSet<usize> = HashSet::new();
        for &bi in &loop_set {
            for s in &f.blocks[bi].stmts {
                if stmt_borrows_mut(s, idx_local) {
                    valid = false;
                    break;
                }
                if let Statement::Assign { place, rvalue, .. } = s {
                    if place.is_plain_local() {
                        *write_counts.entry(place.local).or_insert(0) += 1;
                    }
                    if is_plus_one_rvalue(rvalue, idx_local) && place.is_plain_local() {
                        if place.local != idx_local {
                            inc_tmps.insert(place.local);
                        } else {
                            idx_mut_blocks.insert(bi);
                        }
                    } else if place_writes_local(place, idx_local) {
                        let ok_tmp = matches!(
                            rvalue,
                            Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() && inc_tmps.contains(&p.local)
                        );
                        if !ok_tmp {
                            valid = false;
                            break;
                        }
                        idx_mut_blocks.insert(bi);
                    }
                } else {
                    for_each_stmt_written_local(s, |wl| {
                        if wl == idx_local {
                            valid = false;
                        }
                        *write_counts.entry(wl).or_insert(0) += 1;
                    });
                }
            }
            if matches!(&f.blocks[bi].terminator, Terminator::Call { dst: Some(d), .. } if d.local == idx_local) {
                valid = false;
            }
            if !valid {
                break;
            }
        }
        if !valid || inc_tmps.iter().any(|t| write_counts.get(t).copied().unwrap_or(0) != 1) {
            continue;
        }
        if !entry_le_inv_slice_len(f, pre, &preds, fn_mut_borrowed, idx_local, slice_local) {
            continue;
        }
        // Any exit edge from a block in `loop_set` that has NOT crossed an `idx_local`
        // mutation block (including header-false and short-circuit `&&` exits!) satisfies
        // `idx_local <= slice_local.len()`.
        let mut pre_inc: HashSet<usize> = HashSet::new();
        let mut q = vec![h];
        while let Some(cur) = q.pop() {
            if !pre_inc.insert(cur) || idx_mut_blocks.contains(&cur) {
                continue;
            }
            for &nx in &succs[cur] {
                if nx != h && loop_set.contains(&nx) {
                    q.push(nx);
                }
            }
        }
        let mut exit_edges = HashSet::new();
        for &bi in &pre_inc {
            if idx_mut_blocks.contains(&bi) {
                continue;
            }
            let bid = f.blocks[bi].id.0;
            let mut add = |tb: u32| {
                if !block_ids.contains(&tb) {
                    exit_edges.insert((bid, tb));
                }
            };
            match &f.blocks[bi].terminator {
                Terminator::Goto(t) => add(t.0),
                Terminator::Branch { then_block, else_block, .. } => {
                    add(then_block.0);
                    add(else_block.0);
                }
                Terminator::SwitchInt { targets, otherwise, .. } => {
                    for (_, t) in targets {
                        add(t.0);
                    }
                    add(otherwise.0);
                }
                Terminator::Call { next, .. } => add(next.0),
                Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
        if !exit_edges.is_empty() {
            out.push(InvLenExitPlan { slice_local, idx_local, exit_edges });
        }
    }
    out
}
