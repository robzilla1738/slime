//! CFG analysis (predecessors, dominators, natural loops), single-exit normalization,
//! and bounded inlining of non-recursive active callees for reverse-mode AD.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

use super::AutodiffError;

const MAX_INLINE_BLOCKS: usize = 4_096;

/// Natural loop discovered via dominator back-edge analysis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NaturalLoop {
    pub header: BlockId,
    /// Blocks jumping directly back to `header` (must be dominated by `header`).
    pub latches: BTreeSet<BlockId>,
    /// All blocks inside the loop (includes `header` and all `latches`).
    pub body: BTreeSet<BlockId>,
    /// Loop blocks having an edge to a block outside `body`.
    pub exits: BTreeSet<BlockId>,
    /// Nesting depth (0 = outermost).
    pub depth: usize,
}

/// Complete CFG structure summary for one function.
#[derive(Clone, Debug)]
pub struct CfgInfo {
    pub preds: Vec<Vec<BlockId>>,
    pub reachable: Vec<bool>,
    pub doms: Vec<BTreeSet<BlockId>>,
    pub loops: Vec<NaturalLoop>,
    /// Blocks inside at least one natural loop.
    pub in_loop: BTreeSet<BlockId>,
}

/// Computes predecessors, reachability, dominators, and natural loops of `func`.
pub fn analyze_cfg(func: &Function) -> CfgInfo {
    let n = func.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for bb in &func.blocks {
        for succ in bb.terminator.successors() {
            if succ.index() < n && !preds[succ.index()].contains(&bb.id) {
                preds[succ.index()].push(bb.id);
            }
        }
    }

    // BFS reachability from entry block.
    let mut reachable = vec![false; n];
    let mut stack = vec![func.entry_block];
    while let Some(b) = stack.pop() {
        if b.index() >= n || reachable[b.index()] {
            continue;
        }
        reachable[b.index()] = true;
        for succ in func.blocks[b.index()].terminator.successors() {
            if succ.index() < n && !reachable[succ.index()] {
                stack.push(succ);
            }
        }
    }

    // Iterative dominator sets on reachable blocks.
    let all_reach: BTreeSet<BlockId> = (0..n)
        .filter(|&i| reachable[i])
        .map(|i| BlockId(i as u32))
        .collect();
    let mut doms: Vec<BTreeSet<BlockId>> = (0..n)
        .map(|i| {
            if !reachable[i] {
                BTreeSet::new()
            } else if i == func.entry_block.index() {
                BTreeSet::from([func.entry_block])
            } else {
                all_reach.clone()
            }
        })
        .collect();

    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..n {
            if !reachable[i] || i == func.entry_block.index() {
                continue;
            }
            let rpreds: Vec<BlockId> = preds[i]
                .iter()
                .copied()
                .filter(|p| reachable[p.index()])
                .collect();
            if rpreds.is_empty() {
                continue;
            }
            let mut inter = doms[rpreds[0].index()].clone();
            for p in &rpreds[1..] {
                inter.retain(|d| doms[p.index()].contains(d));
            }
            inter.insert(BlockId(i as u32));
            if inter != doms[i] {
                doms[i] = inter;
                changed = true;
            }
        }
    }

    // Group back-edges by header.
    let mut header_latches: BTreeMap<BlockId, BTreeSet<BlockId>> = BTreeMap::new();
    for bb in &func.blocks {
        if !reachable[bb.id.index()] {
            continue;
        }
        for succ in bb.terminator.successors() {
            if succ.index() < n && doms[bb.id.index()].contains(&succ) {
                header_latches.entry(succ).or_default().insert(bb.id);
            }
        }
    }

    let mut loops = Vec::new();
    let mut in_loop = BTreeSet::new();
    for (header, latches) in header_latches {
        let mut body = BTreeSet::from([header]);
        let mut work: Vec<BlockId> = latches.iter().copied().collect();
        while let Some(node) = work.pop() {
            if !body.insert(node) {
                continue;
            }
            for &p in &preds[node.index()] {
                if reachable[p.index()] && !body.contains(&p) {
                    work.push(p);
                }
            }
        }
        let mut exits = BTreeSet::new();
        for &b in &body {
            if func.blocks[b.index()]
                .terminator
                .successors()
                .iter()
                .any(|s| !body.contains(s))
            {
                exits.insert(b);
            }
        }
        in_loop.extend(body.iter().copied());
        loops.push(NaturalLoop {
            header,
            latches,
            body,
            exits,
            depth: 0,
        });
    }

    // Compute nesting depths.
    let bodies: Vec<BTreeSet<BlockId>> = loops.iter().map(|l| l.body.clone()).collect();
    for (i, lp) in loops.iter_mut().enumerate() {
        lp.depth = bodies
            .iter()
            .enumerate()
            .filter(|(j, other)| *j != i && other.len() > lp.body.len() && lp.body.is_subset(other))
            .count();
    }

    CfgInfo {
        preds,
        reachable,
        doms,
        loops,
        in_loop,
    }
}

/// Checks if a natural loop is a clean single-header, single-latch loop where
/// `header` is the only entry from outside (at any nesting depth).
pub fn is_structured_loop(cfg: &CfgInfo, lp: &NaturalLoop) -> bool {
    if lp.latches.len() != 1 {
        return false;
    }
    // Single external entry into `header` (no jumps into the middle of the loop).
    for &b in &lp.body {
        if b == lp.header {
            continue;
        }
        if cfg.preds[b.index()]
            .iter()
            .any(|p| cfg.reachable[p.index()] && !lp.body.contains(p))
        {
            return false;
        }
    }
    true
}

/// Checks if a natural loop is a clean top-level single-header, single-latch loop where
/// `header` is the only entry from outside and we can cleanly snapshot loop-carried locals.
pub fn is_checkpointable_loop(cfg: &CfgInfo, lp: &NaturalLoop) -> bool {
    lp.depth == 0 && is_structured_loop(cfg, lp)
}

/// Computes the minimal set of upward-exposed loop-carried locals read before being
/// written on some path from `lp.header` (exact checkpoint snapshot state).
pub fn loop_entry_live_locals(func: &Function, lp: &NaturalLoop) -> Vec<LocalId> {
    replay_live_locals(func, lp, BTreeSet::new())
}

/// Replaying a completed loop also needs upward-exposed values that
/// can change between loop exit and the reverse pass.
pub(super) fn replay_live_locals(
    func: &Function,
    lp: &NaturalLoop,
    mut modified: BTreeSet<LocalId>,
) -> Vec<LocalId> {
    let mut used_before_def = BTreeSet::new();
    let mut must_def: BTreeMap<BlockId, BTreeSet<LocalId>> = BTreeMap::new();
    for &b in &lp.body {
        let bb = &func.blocks[b.index()];
        for stmt in &bb.stmts {
            record_stmt_defs(stmt, &mut modified);
        }
        record_term_defs(&bb.terminator, &mut modified);
    }
    // BFS forward from header tracking locals definitely defined along every path so far.
    // Partial field/index writes (`s.a = ...`, `arr[0] = ...`) do NOT kill the whole local.
    let mut work = vec![(lp.header, BTreeSet::<LocalId>::new())];
    let mut seen_blocks: BTreeMap<BlockId, BTreeSet<LocalId>> = BTreeMap::new();
    while let Some((b, mut defs)) = work.pop() {
        let prev = seen_blocks.get(&b);
        if let Some(p) = prev {
            let inter: BTreeSet<LocalId> = p.intersection(&defs).copied().collect();
            if inter == *p {
                continue;
            }
            defs = inter;
        }
        seen_blocks.insert(b, defs.clone());
        let bb = &func.blocks[b.index()];
        for stmt in &bb.stmts {
            let mut uses = BTreeSet::new();
            record_stmt_uses(stmt, &mut uses);
            for u in uses {
                if !defs.contains(&u) {
                    used_before_def.insert(u);
                }
            }
            record_stmt_plain_defs(stmt, &mut defs);
        }
        let mut tuses = BTreeSet::new();
        record_term_uses(&bb.terminator, &mut tuses);
        for u in tuses {
            if !defs.contains(&u) {
                used_before_def.insert(u);
            }
        }
        record_term_plain_defs(&bb.terminator, &mut defs);
        must_def.insert(b, defs.clone());
        for s in bb.terminator.successors() {
            if lp.body.contains(&s) && s != lp.header {
                work.push((s, defs.clone()));
            }
        }
    }
    let _ = must_def;
    used_before_def
        .into_iter()
        .filter(|l| {
            modified.contains(l)
                && !func.locals[l.index()].ty.is_scoped_borrow()
                && !matches!(func.locals[l.index()].ty, Type::Table(_) | Type::Columns(_))
        })
        .collect()
}

/// Rewrites `func` so that all reachable `Terminator::Return` sites store into one return local
/// and jump to a single exit block. Returns the `ret_local` and `exit_block`.
pub fn normalize_single_exit(func: &mut Function) -> (LocalId, BlockId) {
    let ret_sites: Vec<BlockId> = func
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, Terminator::Return { .. }))
        .map(|b| b.id)
        .collect();

    if ret_sites.is_empty() {
        return (LocalId(0), func.entry_block);
    }

    if ret_sites.len() == 1 {
        let bid = ret_sites[0];
        if let Terminator::Return { value: Operand::Copy(p) | Operand::Move(p), .. } =
            &func.blocks[bid.index()].terminator
        {
            if p.is_plain_local() {
                return (p.local, bid);
            }
        }
    }

    let ret_ty = func.ret_ty.clone();
    let span = func.span;
    let ret_local = func.add_local("__ad_ret", ret_ty, true, span);
    let exit_bb = func.add_block();

    for bid in ret_sites {
        let old = std::mem::replace(&mut func.blocks[bid.index()].terminator, Terminator::Goto(exit_bb));
        if let Terminator::Return { value, span: rspan } = old {
            func.blocks[bid.index()].push(Statement::Assign {
                place: Place::local(ret_local),
                rvalue: Rvalue::Use(value),
                span: rspan,
            });
        }
    }

    func.blocks[exit_bb.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ret_local),
        span,
    });
    (ret_local, exit_bb)
}

/// Inlines all non-intrinsic direct `Terminator::Call` targets inside `func` (callee graph must
/// already be verified acyclic by [`super::effects::analyze_differentiability`]).
pub fn inline_direct_callees(module: &Module, func: &mut Function) -> Result<(), AutodiffError> {
    let mut iterations = 0usize;
    loop {
        let call_site = func.blocks.iter().find_map(|bb| match &bb.terminator {
            Terminator::Call { callee: Operand::FuncRef(fid), .. } => {
                let callee = module.functions.get(fid.index())?;
                if callee.intrinsic.is_some() {
                    None
                } else {
                    Some((bb.id, *fid))
                }
            }
            _ => None,
        });
        let Some((call_bid, callee_id)) = call_site else {
            return Ok(());
        };
        iterations += 1;
        if func.blocks.len() > MAX_INLINE_BLOCKS || iterations > MAX_INLINE_BLOCKS {
            return Err(AutodiffError::new(
                "E_AD_INLINE_LIMIT",
                format!("inlining exceeded {MAX_INLINE_BLOCKS} blocks"),
                &func.name,
                func.blocks[call_bid.index()].terminator.span(),
            ));
        }
        let callee = module.functions[callee_id.index()].clone();
        inline_one_call(func, call_bid, &callee)?;
    }
}

fn inline_one_call(
    caller: &mut Function,
    call_bid: BlockId,
    callee: &Function,
) -> Result<(), AutodiffError> {
    let Terminator::Call { args, dst, next, span, .. } =
        std::mem::replace(&mut caller.blocks[call_bid.index()].terminator, Terminator::Unreachable { span: Span::synthetic() })
    else {
        return Err(AutodiffError::new(
            "E_AD_INTERNAL",
            "expected direct Call terminator",
            &caller.name,
            Span::synthetic(),
        ));
    };

    if args.len() != callee.param_count {
        return Err(AutodiffError::new(
            "E_AD_UNSUPPORTED_OP",
            format!("callee `{}` arg count mismatch ({} vs {})", callee.name, args.len(), callee.param_count),
            &caller.name,
            span,
        ));
    }

    // Map callee locals -> caller locals (substitute Ref params only when bound directly to a plain local).
    let mut local_map: BTreeMap<LocalId, LocalId> = BTreeMap::new();
    for (i, ldecl) in callee.locals.iter().enumerate() {
        if i < callee.param_count {
            if ldecl.ty.is_scoped_borrow() {
                if let Operand::Copy(p) | Operand::Move(p) = &args[i] {
                    if p.is_plain_local() {
                        local_map.insert(ldecl.id, p.local);
                        continue;
                    }
                }
            }
            let fresh = caller.add_local(
                format!("__ad_in_{}_{}", callee.name, ldecl.name),
                ldecl.ty.clone(),
                true,
                ldecl.span,
            );
            caller.blocks[call_bid.index()].push(Statement::Assign {
                place: Place::local(fresh),
                rvalue: Rvalue::Use(args[i].clone()),
                span,
            });
            local_map.insert(ldecl.id, fresh);
        } else {
            let fresh = caller.add_local(
                format!("__ad_in_{}_{}", callee.name, ldecl.name),
                ldecl.ty.clone(),
                ldecl.mutable,
                ldecl.span,
            );
            local_map.insert(ldecl.id, fresh);
        }
    }

    // Allocate caller blocks for every callee block.
    let mut block_map: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    for bb in &callee.blocks {
        block_map.insert(bb.id, caller.add_block());
    }

    for bb in &callee.blocks {
        let new_bid = block_map[&bb.id];
        let mut substituted_params = BTreeSet::new();
        for (i, ldecl) in callee.locals.iter().enumerate() {
            if i < callee.param_count && ldecl.ty.is_scoped_borrow() {
                if let Operand::Copy(p) | Operand::Move(p) = &args[i] {
                    if p.is_plain_local() {
                        substituted_params.insert(ldecl.id);
                    }
                }
            }
        }
        for stmt in &bb.stmts {
            if let Statement::StorageLive { local, .. } | Statement::StorageDead { local, .. } = stmt {
                if substituted_params.contains(local) {
                    continue;
                }
            }
            let mapped = remap_stmt(stmt, &local_map);
            caller.blocks[new_bid.index()].push(mapped);
        }
        let term = match &bb.terminator {
            Terminator::Goto(t) => Terminator::Goto(block_map[t]),
            Terminator::Branch { cond, then_block, else_block, span } => Terminator::Branch {
                cond: remap_operand(cond.clone(), &local_map),
                then_block: block_map[then_block],
                else_block: block_map[else_block],
                span: *span,
            },
            Terminator::SwitchInt { discr, targets, otherwise, span } => Terminator::SwitchInt {
                discr: remap_operand(discr.clone(), &local_map),
                targets: targets.iter().map(|(v, b)| (*v, block_map[b])).collect(),
                otherwise: block_map[otherwise],
                span: *span,
            },
            Terminator::Call { callee: cal, args: cargs, dst: cdst, next: cnext, span } => {
                Terminator::Call {
                    callee: remap_operand(cal.clone(), &local_map),
                    args: cargs.iter().map(|a| remap_operand(a.clone(), &local_map)).collect(),
                    dst: cdst.as_ref().map(|p| remap_place(p, &local_map)),
                    next: block_map[cnext],
                    span: *span,
                }
            }
            Terminator::Return { value, span: rspan } => {
                if let Some(d) = &dst {
                    caller.blocks[new_bid.index()].push(Statement::Assign {
                        place: d.clone(),
                        rvalue: Rvalue::Use(remap_operand(value.clone(), &local_map)),
                        span: *rspan,
                    });
                }
                Terminator::Goto(next)
            }
            Terminator::Trap { code, span } => Terminator::Trap { code: *code, span: *span },
            Terminator::Unreachable { span } => Terminator::Unreachable { span: *span },
        };
        caller.blocks[new_bid.index()].set_term(term);
    }

    caller.blocks[call_bid.index()].set_term(Terminator::Goto(block_map[&callee.entry_block]));
    Ok(())
}

fn remap_local(l: LocalId, map: &BTreeMap<LocalId, LocalId>) -> LocalId {
    map.get(&l).copied().unwrap_or(l)
}

fn remap_place(p: &Place, map: &BTreeMap<LocalId, LocalId>) -> Place {
    Place {
        local: remap_local(p.local, map),
        projections: p
            .projections
            .iter()
            .map(|proj| match proj {
                Projection::Index(idx) => Projection::Index(remap_local(*idx, map)),
                other => other.clone(),
            })
            .collect(),
    }
}

fn remap_operand(op: Operand, map: &BTreeMap<LocalId, LocalId>) -> Operand {
    match op {
        Operand::Copy(p) => Operand::Copy(remap_place(&p, map)),
        Operand::Move(p) => Operand::Move(remap_place(&p, map)),
        other => other,
    }
}

fn remap_stmt(stmt: &Statement, map: &BTreeMap<LocalId, LocalId>) -> Statement {
    match stmt {
        Statement::Assign { place, rvalue, span } => Statement::Assign {
            place: remap_place(place, map),
            rvalue: match rvalue {
                Rvalue::Use(op) => Rvalue::Use(remap_operand(op.clone(), map)),
                Rvalue::Borrow { mutable, place: p } => Rvalue::Borrow {
                    mutable: *mutable,
                    place: remap_place(p, map),
                },
                Rvalue::BinaryOp { op, lhs, rhs } => Rvalue::BinaryOp {
                    op: *op,
                    lhs: remap_operand(lhs.clone(), map),
                    rhs: remap_operand(rhs.clone(), map),
                },
                Rvalue::UnaryOp { op, operand } => Rvalue::UnaryOp {
                    op: *op,
                    operand: remap_operand(operand.clone(), map),
                },
                Rvalue::Cast { kind, operand } => Rvalue::Cast {
                    kind: *kind,
                    operand: remap_operand(operand.clone(), map),
                },
                Rvalue::Aggregate { kind, operands } => Rvalue::Aggregate {
                    kind: kind.clone(),
                    operands: operands.iter().map(|o| remap_operand(o.clone(), map)).collect(),
                },
                Rvalue::EnumTag(p) => Rvalue::EnumTag(remap_place(p, map)),
                Rvalue::Subslice { place: p, start, end, mutable } => Rvalue::Subslice {
                    place: remap_place(p, map),
                    start: remap_operand(start.clone(), map),
                    end: remap_operand(end.clone(), map),
                    mutable: *mutable,
                },
                Rvalue::SliceOffset { base, sub } => Rvalue::SliceOffset {
                    base: remap_place(base, map),
                    sub: remap_place(sub, map),
                },
                Rvalue::Len(p) => Rvalue::Len(remap_place(p, map)),
                Rvalue::TableLen { table } => Rvalue::TableLen { table: remap_place(table, map) },
                Rvalue::BufferCapacity { table } => Rvalue::BufferCapacity { table: remap_place(table, map) },
                Rvalue::TableMetric { table, metric } => Rvalue::TableMetric { metric: *metric, table: remap_place(table, map) },
                Rvalue::BufferView { table, mutable } => Rvalue::BufferView {
                    table: remap_place(table, map),
                    mutable: *mutable,
                },
                Rvalue::FreezeBuffer { table } => Rvalue::FreezeBuffer { table: remap_place(table, map) },
                Rvalue::TableContains { table, handle } => Rvalue::TableContains {
                    table: remap_place(table, map),
                    handle: remap_operand(handle.clone(), map),
                },
                Rvalue::TableGet { table, handle } => Rvalue::TableGet {
                    table: remap_place(table, map),
                    handle: remap_operand(handle.clone(), map),
                },
                Rvalue::TableGetAt { table, dense_index } => Rvalue::TableGetAt {
                    table: remap_place(table, map),
                    dense_index: remap_operand(dense_index.clone(), map),
                },
                Rvalue::TableHandleAt { table, dense_index } => Rvalue::TableHandleAt {
                    table: remap_place(table, map),
                    dense_index: remap_operand(dense_index.clone(), map),
                },
                Rvalue::ColumnsLen { columns } => Rvalue::ColumnsLen { columns: remap_place(columns, map) },
                Rvalue::ColumnsCap { columns } => Rvalue::ColumnsCap { columns: remap_place(columns, map) },
                Rvalue::ColumnsGetAt { columns, index } => Rvalue::ColumnsGetAt {
                    columns: remap_place(columns, map),
                    index: remap_operand(index.clone(), map),
                },
                Rvalue::ColumnsProject { columns, fields, mutable } => Rvalue::ColumnsProject {
                    columns: remap_place(columns, map),
                    fields: fields.clone(),
                    mutable: *mutable,
                },
                Rvalue::ColumnsViewLen { view } => Rvalue::ColumnsViewLen { view: remap_place(view, map) },
                Rvalue::ColumnsViewField { view, field_pos } => Rvalue::ColumnsViewField {
                    view: remap_place(view, map),
                    field_pos: *field_pos,
                },
                other => other.clone(),
            },
            span: *span,
        },
        Statement::Swap { a, b, span } => Statement::Swap {
            a: remap_place(a, map),
            b: remap_place(b, map),
            span: *span,
        },
        Statement::Drop { place, span } => Statement::Drop {
            place: remap_place(place, map),
            span: *span,
        },
        Statement::StorageLive { local, span } => Statement::StorageLive {
            local: remap_local(*local, map),
            span: *span,
        },
        Statement::StorageDead { local, span } => Statement::StorageDead {
            local: remap_local(*local, map),
            span: *span,
        },
        Statement::Assert { cond, code, span } => Statement::Assert {
            cond: remap_operand(cond.clone(), map),
            code: *code,
            span: *span,
        },
        other => other.clone(),
    }
}

pub(crate) fn record_place_index_uses(p: &Place, out: &mut BTreeSet<LocalId>) {
    for proj in &p.projections {
        if let Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

pub(crate) fn record_op_uses(op: &Operand, out: &mut BTreeSet<LocalId>) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        out.insert(p.local);
        record_place_index_uses(p, out);
    }
}

pub(crate) fn record_stmt_uses(stmt: &Statement, out: &mut BTreeSet<LocalId>) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if !place.is_plain_local() {
                out.insert(place.local);
                record_place_index_uses(place, out);
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp { operand: op, .. }
                | Rvalue::Cast { operand: op, .. }
                | Rvalue::HandleParts(op) => record_op_uses(op, out),
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    record_op_uses(lhs, out);
                    record_op_uses(rhs, out);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for op in operands {
                        record_op_uses(op, out);
                    }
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
                | Rvalue::ColumnsViewField { view: p, .. } => {
                    out.insert(p.local);
                    record_place_index_uses(p, out);
                }
                Rvalue::Subslice { place: p, start, end, .. } => {
                    out.insert(p.local);
                    record_place_index_uses(p, out);
                    record_op_uses(start, out);
                    record_op_uses(end, out);
                }
                Rvalue::SliceOffset { base, sub } => {
                    out.insert(base.local);
                    out.insert(sub.local);
                    record_place_index_uses(base, out);
                    record_place_index_uses(sub, out);
                }
                Rvalue::TableContains { table, handle }
                | Rvalue::TableGet { table, handle } => {
                    out.insert(table.local);
                    record_op_uses(handle, out);
                }
                Rvalue::TableGetAt { table, dense_index }
                | Rvalue::TableHandleAt { table, dense_index } => {
                    out.insert(table.local);
                    record_op_uses(dense_index, out);
                }
                Rvalue::ColumnsGetAt { columns, index } => {
                    out.insert(columns.local);
                    record_op_uses(index, out);
                }
                _ => {}
            }
        }
        Statement::Swap { a, b, .. } => {
            out.insert(a.local);
            out.insert(b.local);
            record_place_index_uses(a, out);
            record_place_index_uses(b, out);
        }
        Statement::Assert { cond, .. } => record_op_uses(cond, out),
        _ => {}
    }
}

pub(crate) fn record_stmt_defs(stmt: &Statement, out: &mut BTreeSet<LocalId>) {
    match stmt {
        Statement::Assign { place, .. } => {
            out.insert(place.local);
        }
        Statement::Swap { a, b, .. } => {
            out.insert(a.local);
            out.insert(b.local);
        }
        _ => {}
    }
}

pub(crate) fn record_stmt_plain_defs(stmt: &Statement, out: &mut BTreeSet<LocalId>) {
    match stmt {
        Statement::Assign { place, .. } if place.is_plain_local() => {
            out.insert(place.local);
        }
        Statement::Swap { a, b, .. } => {
            if a.is_plain_local() {
                out.insert(a.local);
            }
            if b.is_plain_local() {
                out.insert(b.local);
            }
        }
        _ => {}
    }
}

pub(crate) fn record_term_defs(term: &Terminator, out: &mut BTreeSet<LocalId>) {
    if let Terminator::Call { dst: Some(dst), .. } = term {
        out.insert(dst.local);
    }
}

pub(crate) fn record_term_plain_defs(term: &Terminator, out: &mut BTreeSet<LocalId>) {
    if let Terminator::Call { dst: Some(dst), .. } = term {
        if dst.is_plain_local() {
            out.insert(dst.local);
        }
    }
}

pub(crate) fn record_term_uses(term: &Terminator, out: &mut BTreeSet<LocalId>) {
    match term {
        Terminator::Branch { cond, .. }
        | Terminator::SwitchInt { discr: cond, .. }
        | Terminator::Return { value: cond, .. } => record_op_uses(cond, out),
        Terminator::Call { callee, args, dst, .. } => {
            record_op_uses(callee, out);
            for a in args {
                record_op_uses(a, out);
            }
            if let Some(d) = dst {
                if !d.is_plain_local() {
                    out.insert(d.local);
                    record_place_index_uses(d, out);
                }
            }
        }
        _ => {}
    }
}
