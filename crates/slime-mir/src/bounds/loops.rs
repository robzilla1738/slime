//! Dominators, natural-loop nesting trees, irreducibility rejection, and
//! sound MIR induction-variable loop-bound inference.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{BinOp, ConstValue, Function, Operand, Rvalue, Statement, Terminator};
use crate::span::{MirDiagnostic, Span};
use crate::types::{BlockId, LocalId, Type};

use super::model::{IntRange, LoopBoundOrigin, LoopBoundTable};

/// A single natural loop identified by its unique dominating header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NaturalLoop {
    pub header: usize,
    pub blocks: BTreeSet<usize>,
    pub back_edges: Vec<(usize, usize)>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

/// Complete loop nesting forest for a reducible CFG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopForest {
    pub reachable: Vec<bool>,
    pub idom: Vec<Option<usize>>,
    pub loops: Vec<NaturalLoop>,
    /// Indices into `loops`, ordered strictly innermost before enclosing parents.
    pub innermost_order: Vec<usize>,
    pub header_to_loop: BTreeMap<usize, usize>,
    pub back_edge_set: BTreeSet<(usize, usize)>,
}

/// Error returned when a CFG contains a multi-entry (irreducible) cycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrreducibleCycle {
    pub nodes: Vec<usize>,
}

fn postorder_dfs(entry: usize, succs: &[Vec<usize>]) -> (Vec<usize>, Vec<bool>) {
    let n = succs.len();
    let mut visited = vec![false; n];
    let mut postorder = Vec::with_capacity(n);
    if entry >= n {
        return (postorder, visited);
    }
    let mut stack = vec![(entry, 0usize)];
    visited[entry] = true;
    while let Some((u, next)) = stack.last_mut() {
        if *next >= succs[*u].len() {
            let done = *u;
            stack.pop();
            postorder.push(done);
            continue;
        }
        let v = succs[*u][*next];
        *next += 1;
        if v < n && !visited[v] {
            visited[v] = true;
            stack.push((v, 0));
        }
    }
    (postorder, visited)
}

fn dominates(idom: &[Option<usize>], a: usize, mut b: usize) -> bool {
    loop {
        if b == a {
            return true;
        }
        let Some(parent) = idom[b] else {
            return false;
        };
        if parent == b {
            return false;
        }
        b = parent;
    }
}

fn find_cycle_without_edges(
    entry: usize,
    succs: &[Vec<usize>],
    excluded: &BTreeSet<(usize, usize)>,
) -> Option<Vec<usize>> {
    let n = succs.len();
    let mut state = vec![0u8; n];
    let mut path = vec![entry];
    state[entry] = 1;
    let mut stack = vec![(entry, 0usize)];
    while let Some((u, next)) = stack.last_mut() {
        if *next >= succs[*u].len() {
            let done = *u;
            state[done] = 2;
            stack.pop();
            path.pop();
            continue;
        }
        let v = succs[*u][*next];
        *next += 1;
        if v >= n || excluded.contains(&(*u, v)) {
            continue;
        }
        match state[v] {
            1 => {
                let start = path.iter().position(|&x| x == v).unwrap_or(0);
                let mut cycle = path[start..].to_vec();
                cycle.push(v);
                return Some(cycle);
            }
            2 => {}
            _ => {
                state[v] = 1;
                path.push(v);
                stack.push((v, 0));
            }
        }
    }
    None
}

/// Compute dominators and natural loops for a directed CFG via Cooper-Harvey-Kennedy.
/// Returns `Err(IrreducibleCycle)` if removing dominating back-edges leaves any cycle.
pub fn find_natural_loops(entry: usize, succs: &[Vec<usize>]) -> Result<LoopForest, IrreducibleCycle> {
    let n = succs.len();
    if n == 0 || entry >= n {
        return Ok(LoopForest {
            reachable: vec![false; n],
            idom: vec![None; n],
            loops: Vec::new(),
            innermost_order: Vec::new(),
            header_to_loop: BTreeMap::new(),
            back_edge_set: BTreeSet::new(),
        });
    }

    let (postorder, reachable) = postorder_dfs(entry, succs);
    let mut rpo_num = vec![usize::MAX; n];
    let mut rpo = Vec::with_capacity(postorder.len());
    for (i, &node) in postorder.iter().rev().enumerate() {
        rpo_num[node] = i;
        rpo.push(node);
    }

    let mut preds = vec![Vec::new(); n];
    for (u, edges) in succs.iter().enumerate() {
        if !reachable[u] {
            continue;
        }
        for &v in edges {
            if v < n && reachable[v] {
                preds[v].push(u);
            }
        }
    }

    let mut idom: Vec<Option<usize>> = vec![None; n];
    idom[entry] = Some(entry);
    let intersect = |idom: &[Option<usize>], mut b1: usize, mut b2: usize| -> usize {
        while b1 != b2 {
            while rpo_num[b1] > rpo_num[b2] {
                b1 = idom[b1].unwrap_or(entry);
            }
            while rpo_num[b2] > rpo_num[b1] {
                b2 = idom[b2].unwrap_or(entry);
            }
        }
        b1
    };

    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new_idom: Option<usize> = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect(&idom, p, cur),
                });
            }
            if let Some(cand) = new_idom {
                if idom[b] != Some(cand) {
                    idom[b] = Some(cand);
                    changed = true;
                }
            }
        }
    }

    let mut back_by_header: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    let mut back_edge_set = BTreeSet::new();
    for (u, edges) in succs.iter().enumerate() {
        if !reachable[u] {
            continue;
        }
        for &v in edges {
            if v < n && reachable[v] && dominates(&idom, v, u) {
                back_by_header.entry(v).or_default().push((u, v));
                back_edge_set.insert((u, v));
            }
        }
    }

    if let Some(nodes) = find_cycle_without_edges(entry, succs, &back_edge_set) {
        return Err(IrreducibleCycle { nodes });
    }

    let mut loops = Vec::with_capacity(back_by_header.len());
    let mut header_to_loop = BTreeMap::new();
    for (header, back_edges) in back_by_header {
        let mut blocks = BTreeSet::new();
        blocks.insert(header);
        let mut work = Vec::new();
        for &(tail, _) in &back_edges {
            if blocks.insert(tail) {
                work.push(tail);
            }
        }
        while let Some(node) = work.pop() {
            for &p in &preds[node] {
                if blocks.insert(p) {
                    work.push(p);
                }
            }
        }
        let idx = loops.len();
        header_to_loop.insert(header, idx);
        loops.push(NaturalLoop {
            header,
            blocks,
            back_edges,
            parent: None,
            children: Vec::new(),
        });
    }

    for i in 0..loops.len() {
        let header = loops[i].header;
        let parent = (0..loops.len())
            .filter(|&j| j != i && loops[j].blocks.contains(&header))
            .min_by_key(|&j| loops[j].blocks.len());
        loops[i].parent = parent;
        if let Some(p) = parent {
            loops[p].children.push(i);
        }
    }

    let mut innermost_order: Vec<usize> = (0..loops.len()).collect();
    innermost_order.sort_by_key(|&i| (loops[i].blocks.len(), loops[i].header));

    Ok(LoopForest {
        reachable,
        idom,
        loops,
        innermost_order,
        header_to_loop,
        back_edge_set,
    })
}

/// Exact resolved bound for a single natural loop in MIR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLoopBound {
    pub loop_idx: usize,
    pub header: BlockId,
    pub parent_header: Option<BlockId>,
    /// Maximum back-edges taken in one entry to the loop.
    pub max_back_edges: u64,
    /// When this loop's trip count depends linearly on an enclosing loop's induction
    /// variable, holds the exact total back-edges summed over ALL iterations of that parent.
    pub triangular_total_back_edges: Option<u64>,
    pub origin: LoopBoundOrigin,
    /// True iff `max_back_edges` is exact with no early exit before the induction check.
    pub is_exact_no_early_exit: bool,
}

#[derive(Clone, Copy, Debug)]
struct InductionInfo {
    iv: LocalId,
    init: IntRange,
    step: i128,
    wraps: bool,
    limit_is_exact: bool,
    is_post_tested: bool,
    def_bi: usize,
}

/// Convert a MIR integer constant operand to `i128`.
pub fn const_int(op: &Operand) -> Option<i128> {
    match op {
        Operand::Const(ConstValue::I32(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::I64(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::U32(v)) => Some(i128::from(*v)),
        Operand::Const(ConstValue::U64(v)) => Some(i128::from(*v)),
        _ => None,
    }
}

fn plain_local(op: &Operand) -> Option<LocalId> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => Some(p.local),
        _ => None,
    }
}

fn eval_op_range(op: &Operand, env: &BTreeMap<LocalId, IntRange>) -> Option<IntRange> {
    if let Some(c) = const_int(op) {
        return Some(IntRange::exact(c));
    }
    plain_local(op).and_then(|l| env.get(&l).copied())
}

fn eval_rvalue_range(
    rvalue: &Rvalue,
    dst_ty: Option<&Type>,
    env: &BTreeMap<LocalId, IntRange>,
) -> Option<IntRange> {
    match rvalue {
        Rvalue::Use(op) => eval_op_range(op, env),
        Rvalue::Cast { operand, .. } => {
            let src = eval_op_range(operand, env)?;
            if let Some(bounds) = dst_ty.and_then(IntRange::for_mir_type) {
                src.intersect(bounds)
            } else {
                Some(src)
            }
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            let l = eval_op_range(lhs, env)?;
            let r = eval_op_range(rhs, env)?;
            match op {
                BinOp::CheckedAdd | BinOp::WrapAdd | BinOp::SatAdd => {
                    let sum = l.checked_add(r)?;
                    if let Some(bounds) = dst_ty.and_then(IntRange::for_mir_type) {
                        if bounds.contains(sum.min) && bounds.contains(sum.max) {
                            Some(sum)
                        } else if matches!(op, BinOp::CheckedAdd | BinOp::SatAdd) {
                            sum.intersect(bounds)
                        } else {
                            None
                        }
                    } else {
                        Some(sum)
                    }
                }
                BinOp::CheckedSub | BinOp::WrapSub | BinOp::SatSub => {
                    let diff = l.checked_sub(r)?;
                    if let Some(bounds) = dst_ty.and_then(IntRange::for_mir_type) {
                        if bounds.contains(diff.min) && bounds.contains(diff.max) {
                            Some(diff)
                        } else if matches!(op, BinOp::CheckedSub | BinOp::SatSub) {
                            diff.intersect(bounds)
                        } else {
                            None
                        }
                    } else {
                        Some(diff)
                    }
                }
                BinOp::CheckedMul | BinOp::WrapMul | BinOp::SatMul => {
                    let prod = l.checked_mul(r)?;
                    if let Some(bounds) = dst_ty.and_then(IntRange::for_mir_type) {
                        if bounds.contains(prod.min) && bounds.contains(prod.max) {
                            Some(prod)
                        } else {
                            None
                        }
                    } else {
                        Some(prod)
                    }
                }
                BinOp::BitAnd => {
                    if let Some(mask) = r.exact_value().filter(|&m| m >= 0) {
                        if l.min >= 0 {
                            return IntRange::new(0, l.max.min(mask));
                        }
                    }
                    if let Some(mask) = l.exact_value().filter(|&m| m >= 0) {
                        if r.min >= 0 {
                            return IntRange::new(0, r.max.min(mask));
                        }
                    }
                    None
                }
                BinOp::CheckedRem => {
                    let d = r.exact_value()?;
                    if d > 0 && l.min >= 0 {
                        IntRange::new(0, (d - 1).min(l.max))
                    } else {
                        None
                    }
                }
                BinOp::Shr => {
                    let sh = u32::try_from(r.exact_value()?).ok()?;
                    if l.min >= 0 && sh < 64 {
                        IntRange::new(l.min >> sh, l.max >> sh)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn refine_cmp_env(
    op: BinOp,
    lhs: &Operand,
    rhs: &Operand,
    truth: bool,
    env: &mut BTreeMap<LocalId, IntRange>,
    func: &Function,
) {
    let eff = if truth {
        op
    } else {
        match op {
            BinOp::Lt => BinOp::Ge,
            BinOp::Le => BinOp::Gt,
            BinOp::Gt => BinOp::Le,
            BinOp::Ge => BinOp::Lt,
            BinOp::Eq => BinOp::Ne,
            BinOp::Ne => BinOp::Eq,
            _ => return,
        }
    };
    let apply = |local: LocalId, op: BinOp, bound: IntRange, env: &mut BTreeMap<LocalId, IntRange>| {
        let base = env
            .get(&local)
            .copied()
            .or_else(|| func.locals.get(local.index()).and_then(|l| IntRange::for_mir_type(&l.ty)));
        let Some(cur) = base else { return };
        let next = match op {
            BinOp::Lt => bound.max.checked_sub(1).and_then(|hi| cur.intersect(IntRange { min: cur.min, max: hi })),
            BinOp::Le => cur.intersect(IntRange { min: cur.min, max: bound.max }),
            BinOp::Gt => bound.min.checked_add(1).and_then(|lo| cur.intersect(IntRange { min: lo, max: cur.max })),
            BinOp::Ge => cur.intersect(IntRange { min: bound.min, max: cur.max }),
            BinOp::Eq => cur.intersect(bound),
            BinOp::Ne => None,
            _ => None,
        };
        if let Some(refined) = next {
            env.insert(local, refined);
        }
    };

    if let (Some(l), Some(r)) = (plain_local(lhs), eval_op_range(rhs, env)) {
        apply(l, eff, r, env);
    } else if let (Some(l), Some(r)) = (eval_op_range(lhs, env), plain_local(rhs)) {
        let flipped = match eff {
            BinOp::Lt => BinOp::Gt,
            BinOp::Le => BinOp::Ge,
            BinOp::Gt => BinOp::Lt,
            BinOp::Ge => BinOp::Le,
            other => other,
        };
        apply(r, flipped, l, env);
    }
}

fn collect_local_cmp_defs(func: &Function) -> BTreeMap<(usize, LocalId), (BinOp, Operand, Operand)> {
    let mut out = BTreeMap::new();
    for (bi, bb) in func.blocks.iter().enumerate() {
        for stmt in &bb.stmts {
            if let Statement::Assign {
                place,
                rvalue: Rvalue::BinaryOp { op, lhs, rhs },
                ..
            } = stmt
            {
                if place.projections.is_empty()
                    && matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne)
                {
                    out.insert((bi, place.local), (*op, lhs.clone(), rhs.clone()));
                }
            }
        }
    }
    out
}

type PredEdge = (usize, Option<bool>, Option<(BinOp, Operand, Operand)>);

fn compute_block_entry_ranges(
    func: &Function,
    idx_of: &BTreeMap<BlockId, usize>,
    succs: &[Vec<usize>],
    forest: &LoopForest,
    param_bounds: &BTreeMap<(crate::types::FuncId, LocalId), IntRange>,
) -> Vec<BTreeMap<LocalId, IntRange>> {
    let n = func.blocks.len();
    let cmp_defs = collect_local_cmp_defs(func);
    let mut preds: Vec<Vec<PredEdge>> = vec![Vec::new(); n];
    for (u, bb) in func.blocks.iter().enumerate() {
        if !forest.reachable[u] {
            continue;
        }
        match &bb.terminator {
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let cmp = plain_local(cond).and_then(|l| cmp_defs.get(&(u, l)).cloned());
                if let Some(&t) = idx_of.get(then_block) {
                    if !forest.back_edge_set.contains(&(u, t)) {
                        preds[t].push((u, Some(true), cmp.clone()));
                    }
                }
                if let Some(&e) = idx_of.get(else_block) {
                    if !forest.back_edge_set.contains(&(u, e)) {
                        preds[e].push((u, Some(false), cmp));
                    }
                }
            }
            _ => {
                for &v in &succs[u] {
                    if !forest.back_edge_set.contains(&(u, v)) {
                        preds[v].push((u, None, None));
                    }
                }
            }
        }
    }

    // Topological order over the acyclic graph (back-edges removed).
    let mut in_deg = vec![0usize; n];
    for (v, ps) in preds.iter().enumerate() {
        if forest.reachable[v] {
            in_deg[v] = ps.len();
        }
    }
    let entry_idx = *idx_of.get(&func.entry_block).unwrap_or(&0);
    let mut queue = Vec::new();
    for (i, &deg) in in_deg.iter().enumerate() {
        if forest.reachable[i] && deg == 0 {
            queue.push(i);
        }
    }
    let mut topo = Vec::new();
    while let Some(u) = queue.pop() {
        topo.push(u);
        for &v in &succs[u] {
            if forest.reachable[v] && !forest.back_edge_set.contains(&(u, v)) {
                in_deg[v] -= 1;
                if in_deg[v] == 0 {
                    queue.push(v);
                }
            }
        }
    }

    // Track locals modified inside each loop so values flowing out aren't stale.
    let mut loop_modified: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); forest.loops.len()];
    for (li, lp) in forest.loops.iter().enumerate() {
        for &bi in &lp.blocks {
            record_written_locals(&func.blocks[bi], &mut loop_modified[li]);
        }
    }

    let mut entry_envs: Vec<BTreeMap<LocalId, IntRange>> = vec![BTreeMap::new(); n];
    let mut exit_envs: Vec<BTreeMap<LocalId, IntRange>> = vec![BTreeMap::new(); n];

    for &bi in &topo {
        let mut env = if bi == entry_idx {
            let mut init = BTreeMap::new();
            for p in func.param_locals() {
                if let Some(&custom) = param_bounds.get(&(func.id, p.id)) {
                    init.insert(p.id, custom);
                } else if let Some(ty_range) = IntRange::for_mir_type(&p.ty) {
                    init.insert(p.id, ty_range);
                }
            }
            init
        } else if preds[bi].is_empty() {
            BTreeMap::new()
        } else {
            let mut merged: Option<BTreeMap<LocalId, IntRange>> = None;
            for (p, edge_truth, cmp) in &preds[bi] {
                let mut e = exit_envs[*p].clone();
                if let (Some(truth), Some((op, lhs, rhs))) = (*edge_truth, cmp) {
                    refine_cmp_env(*op, lhs, rhs, truth, &mut e, func);
                }
                merged = Some(match merged {
                    None => e,
                    Some(cur) => join_envs(&cur, &e),
                });
            }
            merged.unwrap_or_default()
        };

        // Drop stale facts for locals written inside any loop whose header is this block.
        if let Some(&li) = forest.header_to_loop.get(&bi) {
            for local in &loop_modified[li] {
                env.remove(local);
            }
        }
        entry_envs[bi] = env.clone();

        let bb = &func.blocks[bi];
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } if place.projections.is_empty() => {
                    let dst_ty = func.locals.get(place.local.index()).map(|l| &l.ty);
                    if let Some(range) = eval_rvalue_range(rvalue, dst_ty, &env) {
                        env.insert(place.local, range);
                    } else {
                        env.remove(&place.local);
                    }
                    if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                        env.remove(&src.local);
                    }
                }
                Statement::Assign { rvalue: Rvalue::Borrow { mutable: true, place: src }, .. } => {
                    env.remove(&src.local);
                }
                Statement::Assert { cond, .. } => {
                    if let Some(l) = plain_local(cond) {
                        if let Some((op, lhs, rhs)) = cmp_defs.get(&(bi, l)) {
                            refine_cmp_env(*op, lhs, rhs, true, &mut env, func);
                        }
                    }
                }
                Statement::Swap { a, b, .. } => {
                    env.remove(&a.local);
                    env.remove(&b.local);
                }
                Statement::CapabilityCall { dst: Some(p), .. }
                | Statement::TableRemove { dst: Some(p), .. }
                | Statement::TableSwapRemove { dst: Some(p), .. }
                | Statement::TableTake { dst: p, .. }
                | Statement::ColumnsPop { dst: Some(p), .. }
                | Statement::ColumnsRemove { dst: Some(p), .. }
                | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                    env.remove(&p.local);
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
            env.remove(&p.local);
        }
        exit_envs[bi] = env;
    }
    entry_envs
}

fn join_envs(a: &BTreeMap<LocalId, IntRange>, b: &BTreeMap<LocalId, IntRange>) -> BTreeMap<LocalId, IntRange> {
    let mut out = BTreeMap::new();
    for (&k, &va) in a {
        if let Some(&vb) = b.get(&k) {
            out.insert(k, IntRange { min: va.min.min(vb.min), max: va.max.max(vb.max) });
        }
    }
    out
}

fn record_written_locals(bb: &crate::ir::BasicBlock, out: &mut BTreeSet<LocalId>) {
    for stmt in &bb.stmts {
        match stmt {
            Statement::Assign { place, rvalue, .. } => {
                out.insert(place.local);
                if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                    out.insert(src.local);
                }
            }
            Statement::Swap { a, b, .. } => {
                out.insert(a.local);
                out.insert(b.local);
            }
            Statement::CapabilityCall { dst: Some(p), .. }
            | Statement::TableRemove { dst: Some(p), .. }
            | Statement::TableSwapRemove { dst: Some(p), .. }
            | Statement::TableTake { dst: p, .. }
            | Statement::ColumnsPop { dst: Some(p), .. }
            | Statement::ColumnsRemove { dst: Some(p), .. }
            | Statement::ColumnsSwapRemove { dst: Some(p), .. }
            | Statement::ColumnsWithAt { dst: Some(p), .. } => {
                out.insert(p.local);
            }
            _ => {}
        }
    }
    if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
        out.insert(p.local);
    }
}

fn extract_loop_invariant_init(
    func: &Function,
    idx_of: &BTreeMap<BlockId, usize>,
    forest: &LoopForest,
    lp: &NaturalLoop,
    pre_envs: &[BTreeMap<LocalId, IntRange>],
    iv: LocalId,
    param_bounds: &BTreeMap<(crate::types::FuncId, LocalId), IntRange>,
) -> Option<IntRange> {
    let mut init: Option<IntRange> = None;
    for (u, bb) in func.blocks.iter().enumerate() {
        if !forest.reachable[u] || lp.blocks.contains(&u) {
            continue;
        }
        let enters_header = bb.terminator.successors().iter().any(|s| idx_of.get(s) == Some(&lp.header));
        if !enters_header {
            continue;
        }
        let mut env = pre_envs[u].clone();
        for stmt in &bb.stmts {
            if let Statement::Assign { place, rvalue, .. } = stmt {
                if place.projections.is_empty() {
                    let dst_ty = func.locals.get(place.local.index()).map(|l| &l.ty);
                    if let Some(r) = eval_rvalue_range(rvalue, dst_ty, &env) {
                        env.insert(place.local, r);
                    } else {
                        env.remove(&place.local);
                    }
                }
            }
        }
        let edge_range = env.get(&iv).copied().or_else(|| param_bounds.get(&(func.id, iv)).copied())?;
        init = Some(match init {
            None => edge_range,
            Some(cur) => IntRange { min: cur.min.min(edge_range.min), max: cur.max.max(edge_range.max) },
        });
    }
    init
}

/// Find the unique constant delta `iv = iv +/- step` executed on every back-edge path.
/// Returns `(step, is_wrapping, def_block_idx)` or `None` if `iv` is modified inconsistently or aliased.
fn extract_iv_step(func: &Function, lp: &NaturalLoop, iv: LocalId) -> Option<(i128, bool, usize, usize)> {
    // Reject if `iv` is mutably borrowed, swapped, or written by a call/effect inside the loop.
    let mut defs: Vec<(usize, usize, &Rvalue)> = Vec::new();
    for &bi in &lp.blocks {
        let bb = &func.blocks[bi];
        for (si, stmt) in bb.stmts.iter().enumerate() {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if let Rvalue::Borrow { mutable: true, place: src } = rvalue {
                        if src.local == iv {
                            return None;
                        }
                    }
                    if place.local == iv {
                        if !place.projections.is_empty() {
                            return None;
                        }
                        defs.push((bi, si, rvalue));
                    }
                }
                Statement::Swap { a, b, .. } if a.local == iv || b.local == iv => return None,
                Statement::CapabilityCall { dst: Some(p), .. }
                | Statement::TableRemove { dst: Some(p), .. }
                | Statement::TableSwapRemove { dst: Some(p), .. }
                | Statement::TableTake { dst: p, .. }
                | Statement::ColumnsPop { dst: Some(p), .. }
                | Statement::ColumnsRemove { dst: Some(p), .. }
                | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsWithAt { dst: Some(p), .. }
                    if p.local == iv =>
                {
                    return None
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
            if p.local == iv {
                return None;
            }
        }
    }
    if defs.len() != 1 {
        return None;
    }
    let (def_bi, def_stmt_idx, rvalue) = defs[0];
    // Every back-edge tail must be reachable only through `def_bi` — require `def_bi`
    // to be strictly inside the loop on a single-update linear chain (dominates every latch).
    let mut cur_rvalue = rvalue;
    let mut cur_bi = def_bi;
    for _ in 0..4 {
        match cur_rvalue {
            Rvalue::Use(op) => {
                let tmp = plain_local(op)?;
                if tmp == iv {
                    return None;
                }
                let tmp_def = func.blocks[cur_bi].stmts.iter().rev().find_map(|s| match s {
                    Statement::Assign { place, rvalue, .. } if place.local == tmp && place.projections.is_empty() => {
                        Some(rvalue)
                    }
                    _ => None,
                })?;
                cur_rvalue = tmp_def;
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let (is_sub, wraps) = match op {
                    BinOp::CheckedAdd => (false, false),
                    BinOp::WrapAdd => (false, true),
                    BinOp::CheckedSub => (true, false),
                    BinOp::WrapSub => (true, true),
                    _ => return None,
                };
                let step = if plain_local(lhs) == Some(iv) {
                    let k = const_int(rhs)?;
                    if is_sub { k.checked_neg()? } else { k }
                } else if !is_sub && plain_local(rhs) == Some(iv) {
                    const_int(lhs)?
                } else {
                    return None;
                };
                if step == 0 {
                    return None;
                }
                // Verify `def_bi` executes on every back-edge path (simple check: single latch == def_bi,
                // or def_bi is unconditionally on the only path to every back-edge tail).
                if !lp.back_edges.iter().all(|&(tail, _)| block_always_passed(func, lp, def_bi, tail)) {
                    return None;
                }
                return Some((step, wraps, def_bi, def_stmt_idx));
            }
            _ => return None,
        }
        cur_bi = def_bi;
    }
    None
}

fn can_reach_before_target(
    func: &Function,
    idx_of: &BTreeMap<BlockId, usize>,
    outer: &NaturalLoop,
    needle: usize,
    stop: usize,
) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = vec![outer.header];
    while let Some(u) = stack.pop() {
        if u == stop || !visited.insert(u) {
            continue;
        }
        if u == needle {
            return true;
        }
        for succ in func.blocks[u].terminator.successors() {
            if let Some(&si) = idx_of.get(&succ) {
                if outer.blocks.contains(&si) && si != outer.header {
                    stack.push(si);
                }
            }
        }
    }
    false
}

fn find_cmp_stmt_idx(bb: &crate::ir::BasicBlock, cond_local: LocalId) -> Option<usize> {
    bb.stmts.iter().rposition(|stmt| {
        matches!(
            stmt,
            Statement::Assign {
                place,
                rvalue: Rvalue::BinaryOp {
                    op: BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne,
                    ..
                },
                ..
            } if place.local == cond_local && place.projections.is_empty()
        )
    })
}

fn block_always_passed(func: &Function, lp: &NaturalLoop, target: usize, tail: usize) -> bool {
    if target == tail {
        return true;
    }
    // Conservative check: verify no path from header to tail avoids `target`.
    let mut visited = BTreeSet::new();
    let mut stack = vec![lp.header];
    while let Some(u) = stack.pop() {
        if u == target || !visited.insert(u) {
            continue;
        }
        if u == tail {
            return false;
        }
        for succ in func.blocks[u].terminator.successors() {
            if let Some(si) = func.blocks.iter().position(|b| b.id == succ) {
                if lp.blocks.contains(&si) && si != lp.header {
                    stack.push(si);
                }
            }
        }
    }
    true
}

fn compute_back_edges(
    stay_op: BinOp,
    init: IntRange,
    limit: IntRange,
    step: i128,
    wraps: bool,
    iv_bounds: Option<IntRange>,
) -> Option<(u64, bool)> {
    let abs_step = step.unsigned_abs();
    if abs_step == 0 {
        return None;
    }
    let exact = init.exact_value().is_some() && limit.exact_value().is_some();

    let (iters, wrap_safe) = if step > 0 {
        match stay_op {
            BinOp::Lt => {
                let iters = if init.min >= limit.max {
                    0u128
                } else {
                    let span = limit.max.checked_sub(init.min)? as u128;
                    span.div_ceil(abs_step)
                };
                // Wrapping is safe iff `init + (iters - 1) * step` stays <= type MAX,
                // wait: on iteration `iters`, `iv` becomes `init + iters * step` — if that wraps
                // below `limit`, the loop would NOT terminate!
                let safe = !wraps
                    || iv_bounds.is_some_and(|b| {
                        let last = i128::try_from(iters).ok().and_then(|k| k.checked_mul(step)).and_then(|d| init.max.checked_add(d));
                        last.is_some_and(|v| v <= b.max)
                    });
                (iters, safe)
            }
            BinOp::Le => {
                let iters = if init.min > limit.max {
                    0u128
                } else {
                    let span = limit.max.checked_sub(init.min)? as u128;
                    span / abs_step + 1
                };
                let safe = !wraps
                    || iv_bounds.is_some_and(|b| {
                        let last = i128::try_from(iters).ok().and_then(|k| k.checked_mul(step)).and_then(|d| init.max.checked_add(d));
                        last.is_some_and(|v| v <= b.max)
                    });
                (iters, safe)
            }
            BinOp::Ne => {
                if wraps {
                    return None;
                }
                let lo = init.exact_value()?;
                let hi = limit.exact_value()?;
                if lo > hi {
                    return None;
                }
                let diff = hi.checked_sub(lo)? as u128;
                if !diff.is_multiple_of(abs_step) {
                    return None;
                }
                (diff / abs_step, true)
            }
            _ => return None,
        }
    } else {
        // Negative step (countdown).
        match stay_op {
            BinOp::Gt => {
                let iters = if init.max <= limit.min {
                    0u128
                } else {
                    let span = init.max.checked_sub(limit.min)? as u128;
                    span.div_ceil(abs_step)
                };
                let safe = !wraps
                    || iv_bounds.is_some_and(|b| {
                        let last = i128::try_from(iters).ok().and_then(|k| k.checked_mul(step)).and_then(|d| init.min.checked_add(d));
                        last.is_some_and(|v| v >= b.min)
                    });
                (iters, safe)
            }
            BinOp::Ge => {
                let iters = if init.max < limit.min {
                    0u128
                } else {
                    let span = init.max.checked_sub(limit.min)? as u128;
                    span / abs_step + 1
                };
                let safe = !wraps
                    || iv_bounds.is_some_and(|b| {
                        let last = i128::try_from(iters).ok().and_then(|k| k.checked_mul(step)).and_then(|d| init.min.checked_add(d));
                        last.is_some_and(|v| v >= b.min)
                    });
                (iters, safe)
            }
            BinOp::Ne => {
                if wraps {
                    return None;
                }
                let hi = init.exact_value()?;
                let lo = limit.exact_value()?;
                if hi < lo {
                    return None;
                }
                let diff = hi.checked_sub(lo)? as u128;
                if !diff.is_multiple_of(abs_step) {
                    return None;
                }
                (diff / abs_step, true)
            }
            _ => return None,
        }
    };

    if !wrap_safe {
        return None;
    }
    let count = u64::try_from(iters).ok()?;
    Some((count, exact))
}

fn loop_has_early_exit(func: &Function, lp: &NaturalLoop, test_bi: usize, idx_of: &BTreeMap<BlockId, usize>) -> bool {
    for &bi in &lp.blocks {
        if bi == test_bi {
            continue;
        }
        for succ in func.blocks[bi].terminator.successors() {
            if let Some(&si) = idx_of.get(&succ) {
                if !lp.blocks.contains(&si) {
                    return true;
                }
            }
        }
        if matches!(func.blocks[bi].terminator, Terminator::Return { .. } | Terminator::Trap { .. }) {
            return true;
        }
    }
    false
}

fn header_span(bb: &crate::ir::BasicBlock) -> Span {
    bb.stmts
        .iter()
        .map(Statement::span)
        .find(|s| !s.is_synthetic())
        .unwrap_or_else(|| bb.terminator.span())
}

/// Resolve loop bounds (stated or inferred) for every natural loop in `func`.
pub fn resolve_mir_loop_bounds(
    func: &Function,
    idx_of: &BTreeMap<BlockId, usize>,
    succs: &[Vec<usize>],
    forest: &LoopForest,
    stated: &LoopBoundTable,
    param_bounds: &BTreeMap<(crate::types::FuncId, LocalId), IntRange>,
) -> Result<Vec<ResolvedLoopBound>, Vec<MirDiagnostic>> {
    let pre_envs = compute_block_entry_ranges(func, idx_of, succs, forest, param_bounds);
    let cmp_defs = collect_local_cmp_defs(func);
    let mut resolved: Vec<Option<ResolvedLoopBound>> = vec![None; forest.loops.len()];
    let mut inductions: Vec<Option<InductionInfo>> = vec![None; forest.loops.len()];
    let mut diags = Vec::new();

    // Process outermost-first so enclosing induction variables are known when checking triangular inner loops.
    let mut outer_order: Vec<usize> = (0..forest.loops.len()).collect();
    outer_order.sort_by_key(|&i| (std::cmp::Reverse(forest.loops[i].blocks.len()), forest.loops[i].header));

    for li in outer_order {
        let lp = &forest.loops[li];
        let header_bb = &func.blocks[lp.header];
        let header_id = header_bb.id;
        let parent_header = lp.parent.map(|p| func.blocks[forest.loops[p].header].id);
        let h_span = header_span(header_bb);
        let user_bound = stated.lookup(func.id, header_id, h_span);

        // Identify a header-exit branch (while-style) or single latch-exit branch (do-while-style).
        let exit_branch = {
            let mut found = None;
            let candidates: Vec<usize> = std::iter::once(lp.header)
                .chain(lp.back_edges.iter().map(|&(tail, _)| tail))
                .collect();
            for cand in candidates {
                if let Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                    ..
                } = &func.blocks[cand].terminator
                {
                    let then_in = idx_of.get(then_block).is_some_and(|s| lp.blocks.contains(s));
                    let else_in = idx_of.get(else_block).is_some_and(|s| lp.blocks.contains(s));
                    if then_in != else_in {
                        if let Some(cond_local) = plain_local(cond) {
                            if let Some((op, lhs, rhs)) = cmp_defs.get(&(cand, cond_local)) {
                                let stay_op = if then_in {
                                    *op
                                } else {
                                    match op {
                                        BinOp::Lt => BinOp::Ge,
                                        BinOp::Le => BinOp::Gt,
                                        BinOp::Gt => BinOp::Le,
                                        BinOp::Ge => BinOp::Lt,
                                        BinOp::Eq => BinOp::Ne,
                                        BinOp::Ne => BinOp::Eq,
                                        _ => continue,
                                    }
                                };
                                found = Some((cand, find_cmp_stmt_idx(&func.blocks[cand], cond_local), stay_op, lhs.clone(), rhs.clone()));
                                break;
                            }
                        }
                    }
                }
            }
            found
        };

        let mut inferred: Option<(u64, Option<u64>, bool, Option<InductionInfo>)> = None;

        if let Some((test_bi, cmp_stmt_idx, stay_op, lhs, rhs)) = exit_branch {
            let iv_limit = if let Some(l) = plain_local(&lhs) {
                Some((l, stay_op, rhs.clone()))
            } else if let Some(r) = plain_local(&rhs) {
                let flipped = match stay_op {
                    BinOp::Lt => BinOp::Gt,
                    BinOp::Le => BinOp::Ge,
                    BinOp::Gt => BinOp::Lt,
                    BinOp::Ge => BinOp::Le,
                    other => other,
                };
                Some((r, flipped, lhs.clone()))
            } else {
                None
            };

            // Try both sides if neither or both are locals (e.g. `j < i` where `i` is outer iv).
            let mut candidates = Vec::new();
            if let Some(c) = iv_limit {
                candidates.push(c);
            }
            if let (Some(_), Some(r)) = (plain_local(&lhs), plain_local(&rhs)) {
                let flipped = match stay_op {
                    BinOp::Lt => BinOp::Gt,
                    BinOp::Le => BinOp::Ge,
                    BinOp::Gt => BinOp::Lt,
                    BinOp::Ge => BinOp::Le,
                    other => other,
                };
                candidates.push((r, flipped, lhs));
            }

            for (iv, op, lim_op) in candidates {
                let Some((step, wraps, def_bi, def_stmt_idx)) = extract_iv_step(func, lp, iv) else {
                    continue;
                };
                let Some(init) = extract_loop_invariant_init(func, idx_of, forest, lp, &pre_envs, iv, param_bounds) else {
                    continue;
                };
                let iv_bounds = func.locals.get(iv.index()).and_then(|l| IntRange::for_mir_type(&l.ty));
                // Check triangular inner loop against enclosing induction variable first.
                // Only valid when the outer loop is pre-tested and its IV is NOT modified
                // on any path from the outer header to the inner header.
                let mut triangular_total = None;
                let mut limit_range = eval_op_range(&lim_op, &pre_envs[lp.header]);
                if let (Some(parent_idx), Some(lim_local)) = (lp.parent, plain_local(&lim_op)) {
                    if let (Some(p_ind), Some(p_res)) = (inductions[parent_idx], &resolved[parent_idx]) {
                        let p_lp = &forest.loops[parent_idx];
                        let outer_unmodified =
                            !can_reach_before_target(func, idx_of, p_lp, p_ind.def_bi, lp.header);
                        if lim_local == p_ind.iv
                            && !p_ind.is_post_tested
                            && outer_unmodified
                            && p_ind.step == 1
                            && !p_ind.wraps
                            && p_ind.init.exact_value() == Some(0)
                            && init.exact_value() == Some(0)
                            && step == 1
                            && !wraps
                        {
                            let n = u128::from(p_res.max_back_edges);
                            if op == BinOp::Lt {
                                let sum = n.saturating_mul(n.saturating_sub(1)) / 2;
                                triangular_total = u64::try_from(sum).ok();
                                limit_range = IntRange::new(0, i128::from(p_res.max_back_edges.saturating_sub(1)));
                            } else if op == BinOp::Le {
                                let sum = n.saturating_mul(n.saturating_add(1)) / 2;
                                triangular_total = u64::try_from(sum).ok();
                                limit_range = IntRange::new(0, i128::from(p_res.max_back_edges.saturating_sub(1)));
                            }
                        }
                    }
                }
                let Some(lim_range) = limit_range else {
                    continue;
                };
                // Reject if limit local is mutated inside this loop.
                if let Some(lim_local) = plain_local(&lim_op) {
                    let mut lim_written = BTreeSet::new();
                    for &bi in &lp.blocks {
                        record_written_locals(&func.blocks[bi], &mut lim_written);
                    }
                    if lim_written.contains(&lim_local) {
                        continue;
                    }
                }
                let Some((raw_iters, exact_cmp)) = compute_back_edges(op, init, lim_range, step, wraps, iv_bounds) else {
                    continue;
                };
                // When `def_bi == test_bi`, the loop is post-tested only if `iv` is updated
                // strictly before the exit comparison statement.
                let is_post_tested = if def_bi == test_bi {
                    cmp_stmt_idx.is_some_and(|cmp_si| def_stmt_idx < cmp_si)
                } else {
                    test_bi != lp.header && block_always_passed(func, lp, def_bi, test_bi)
                };
                // A post-tested (do-while) loop takes at most `iters - 1` back-edges (0 if iters <= 1).
                let max_back = if is_post_tested { raw_iters.saturating_sub(1) } else { raw_iters };
                let no_early_exit = !loop_has_early_exit(func, lp, test_bi, idx_of);
                let info = InductionInfo {
                    iv,
                    init,
                    step,
                    wraps,
                    limit_is_exact: lim_range.exact_value().is_some(),
                    is_post_tested,
                    def_bi,
                };
                inferred = Some((max_back, triangular_total, exact_cmp && no_early_exit && info.limit_is_exact, Some(info)));
                break;
            }
        }

        match (user_bound, inferred) {
            (Some(s), Some((inf_back, _, true, _))) if s < inf_back => {
                diags.push(
                    MirDiagnostic::error(
                        "E_BOUND_UNSOUND_LOOP_BOUND",
                        format!(
                            "stated loop bound {s} at block {} in `{}` is smaller than proven exact iteration count {inf_back}",
                            header_id.0, func.name
                        ),
                        header_bb.terminator.span(),
                    )
                    .with_func(&func.name),
                );
            }
            (Some(s), _) => {
                resolved[li] = Some(ResolvedLoopBound {
                    loop_idx: li,
                    header: header_id,
                    parent_header,
                    max_back_edges: s,
                    triangular_total_back_edges: None,
                    origin: LoopBoundOrigin::Stated,
                    is_exact_no_early_exit: false,
                });
            }
            (None, Some((inf_back, tri, exact, info))) => {
                inductions[li] = info;
                resolved[li] = Some(ResolvedLoopBound {
                    loop_idx: li,
                    header: header_id,
                    parent_header,
                    max_back_edges: inf_back,
                    triangular_total_back_edges: tri,
                    origin: LoopBoundOrigin::Inferred,
                    is_exact_no_early_exit: exact,
                });
            }
            (None, None) => {
                diags.push(
                    MirDiagnostic::error(
                        "E_BOUND_UNBOUNDED_LOOP",
                        format!(
                            "loop at block {} in `{}` has no inferred or stated iteration bound",
                            header_id.0, func.name
                        ),
                        h_span,
                    )
                    .with_func(&func.name),
                );
            }
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }
    Ok(resolved.into_iter().map(|r| r.expect("every loop resolved")).collect())
}
