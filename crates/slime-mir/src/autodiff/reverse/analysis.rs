//! Read/use analysis, block-local adjoint analysis, and saved-value collection.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    BinOp, Function, Module, Operand, Place, Projection, Rvalue, Statement, Terminator, UnOp,
};
use crate::types::{BlockId, LocalId, Type};

use super::super::cfg::{record_stmt_defs, record_term_defs, CfgInfo};
use super::{RevBlockInfo, SaveCtx, SavedExpr, SavedNeed, SavedRole};

fn record_place_reads(p: &Place, out: &mut Vec<LocalId>) {
    out.push(p.local);
    for pr in &p.projections {
        if let Projection::Index(idx) = pr {
            out.push(*idx);
        }
    }
}

fn record_op_reads(op: &Operand, out: &mut Vec<LocalId>) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        record_place_reads(p, out);
    }
}

pub(super) fn record_stmt_reads(stmt: &Statement, out: &mut Vec<LocalId>) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            for pr in &place.projections {
                if let Projection::Index(idx) = pr {
                    out.push(*idx);
                }
            }
            match rvalue {
                Rvalue::Use(o) | Rvalue::Cast { operand: o, .. } | Rvalue::UnaryOp { operand: o, .. } | Rvalue::HandleParts(o) => record_op_reads(o, out),
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    record_op_reads(lhs, out);
                    record_op_reads(rhs, out);
                }
                Rvalue::Aggregate { operands, .. } => {
                    for o in operands {
                        record_op_reads(o, out);
                    }
                }
                Rvalue::Borrow { place: p, .. } | Rvalue::EnumTag(p) | Rvalue::Len(p) | Rvalue::TableLen { table: p } | Rvalue::BufferView { table: p, .. } | Rvalue::FreezeBuffer { table: p } | Rvalue::ColumnsLen { columns: p } | Rvalue::ColumnsCap { columns: p } | Rvalue::ColumnsProject { columns: p, .. } | Rvalue::ColumnsViewLen { view: p } | Rvalue::ColumnsViewField { view: p, .. } => record_place_reads(p, out),
                Rvalue::Subslice { place: p, start, end, .. } => {
                    record_place_reads(p, out);
                    record_op_reads(start, out);
                    record_op_reads(end, out);
                }
                Rvalue::SliceOffset { base, sub } => {
                    record_place_reads(base, out);
                    record_place_reads(sub, out);
                }
                Rvalue::TableContains { table, handle } | Rvalue::TableGet { table, handle } => {
                    record_place_reads(table, out);
                    record_op_reads(handle, out);
                }
                Rvalue::TableGetAt { table, dense_index } | Rvalue::TableHandleAt { table, dense_index } => {
                    record_place_reads(table, out);
                    record_op_reads(dense_index, out);
                }
                Rvalue::ColumnsGetAt { columns, index } => {
                    record_place_reads(columns, out);
                    record_op_reads(index, out);
                }
                _ => {}
            }
        }
        Statement::Swap { a, b, .. } => {
            record_place_reads(a, out);
            record_place_reads(b, out);
        }
        Statement::Assert { cond, .. } => record_op_reads(cond, out),
        Statement::Print { value: Some(v), .. } => record_op_reads(v, out),
        Statement::CapabilityCall { args, .. } => {
            for a in args {
                record_op_reads(a, out);
            }
        }
        _ => {}
    }
}

pub(super) fn record_term_reads(term: &Terminator, out: &mut Vec<LocalId>) {
    match term {
        Terminator::Branch { cond, .. } => record_op_reads(cond, out),
        Terminator::SwitchInt { discr, .. } => record_op_reads(discr, out),
        Terminator::Return { value, .. } => record_op_reads(value, out),
        Terminator::Call { args, dst, .. } => {
            for a in args {
                record_op_reads(a, out);
            }
            if let Some(d) = dst {
                for pr in &d.projections {
                    if let Projection::Index(idx) = pr {
                        out.push(*idx);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn analyze_rev_block_info(
    work: &Function,
    cfg: &CfgInfo,
    ret_local: LocalId,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
) -> RevBlockInfo {
    let mut borrowed: BTreeSet<LocalId> = BTreeSet::new();
    let mut blocks_touching: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    let mut term_locals: BTreeSet<LocalId> = BTreeSet::new();
    let mut def_counts: BTreeMap<LocalId, usize> = BTreeMap::new();
    let mut use_counts: BTreeMap<LocalId, usize> = BTreeMap::new();

    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        for s in &bb.stmts {
            if let Statement::Assign { rvalue: Rvalue::Borrow { place: src, .. } | Rvalue::Subslice { place: src, .. }, .. } = s {
                borrowed.insert(src.local);
            }
            let mut reads = Vec::new();
            record_stmt_reads(s, &mut reads);
            for l in reads {
                blocks_touching.entry(l).or_default().insert(bb.id);
                *use_counts.entry(l).or_insert(0) += 1;
            }
            let mut defs = BTreeSet::new();
            record_stmt_defs(s, &mut defs);
            for l in defs {
                blocks_touching.entry(l).or_default().insert(bb.id);
                *def_counts.entry(l).or_insert(0) += 1;
            }
        }
        let mut t_reads = Vec::new();
        record_term_reads(&bb.terminator, &mut t_reads);
        for l in t_reads {
            blocks_touching.entry(l).or_default().insert(bb.id);
            term_locals.insert(l);
            *use_counts.entry(l).or_insert(0) += 1;
        }
        if let Terminator::Call { dst: Some(d), .. } = &bb.terminator {
            blocks_touching.entry(d.local).or_default().insert(bb.id);
            term_locals.insert(d.local);
            *def_counts.entry(d.local).or_insert(0) += 1;
        }
    }

    let mut block_local_adjs: BTreeMap<BlockId, BTreeSet<LocalId>> = BTreeMap::new();
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut seen_def: BTreeSet<LocalId> = BTreeSet::new();
        let mut read_before_def: BTreeSet<LocalId> = BTreeSet::new();
        for s in &bb.stmts {
            let mut reads = Vec::new();
            record_stmt_reads(s, &mut reads);
            for l in reads {
                if !seen_def.contains(&l) {
                    read_before_def.insert(l);
                }
            }
            if let Statement::Assign { place, .. } = s {
                if place.is_plain_local() {
                    seen_def.insert(place.local);
                }
            }
        }
        let mut locals = BTreeSet::new();
        for &l in &seen_def {
            if l.index() < work.param_count || l == ret_local || !active_locals.contains(&l) {
                continue;
            }
            if borrowed.contains(&l) || term_locals.contains(&l) || read_before_def.contains(&l) {
                continue;
            }
            let ty = &work.locals[l.index()].ty;
            if !matches!(ty, Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4) {
                continue;
            }
            if blocks_touching.get(&l).is_some_and(|bs| bs.len() == 1 && bs.contains(&bb.id)) {
                if let Some(&aid) = adj_local.get(&l) {
                    locals.insert(aid);
                }
            }
        }
        block_local_adjs.insert(bb.id, locals);
    }

    RevBlockInfo {
        block_local_adjs,
        def_counts,
        use_counts,
        borrowed_locals: borrowed,
    }
}

pub(super) fn collect_indirectly_mutated_locals(work: &Function) -> BTreeSet<LocalId> {
    let mut borrowed = BTreeSet::new();
    let mut mut_refs = BTreeSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for bb in &work.blocks {
            for s in &bb.stmts {
                if let Statement::Assign { place, rvalue, .. } = s {
                    match rvalue {
                        Rvalue::Borrow { mutable: true, place: src }
                        | Rvalue::Subslice { mutable: true, place: src, .. } => {
                            if borrowed.insert(src.local) {
                                changed = true;
                            }
                            if mut_refs.insert(place.local) {
                                changed = true;
                            }
                        }
                        Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                            if mut_refs.contains(&src.local) =>
                        {
                            if mut_refs.insert(place.local) {
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    borrowed
}

pub(super) fn collect_saved_needs(
    module: &Module,
    work: &Function,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    always_tape_loops: bool,
) -> BTreeMap<BlockId, BTreeMap<usize, SavedNeed>> {
    let indirectly_mutated = collect_indirectly_mutated_locals(work);
    let mut written_in_block = vec![BTreeSet::new(); work.blocks.len()];
    let mut written_anywhere = BTreeSet::new();
    for bb in &work.blocks {
        let defs = &mut written_in_block[bb.id.index()];
        for s in &bb.stmts {
            record_stmt_defs(s, defs);
        }
        record_term_defs(&bb.terminator, defs);
        if bb.id != work.entry_block {
            written_anywhere.extend(defs.iter().copied());
        }
    }

    // An entry-only scalar is initialized before any loop. It remains
    // readable during replay unless a mutable borrow can reach it.
    let entry = &written_in_block[work.entry_block.index()];
    let mut entry_scalars = BTreeSet::new();
    if always_tape_loops && !cfg.in_loop.contains(&work.entry_block) {
        entry_scalars.extend(entry.difference(&written_anywhere).copied().filter(|id| {
            matches!(work.locals[id.index()].ty, Type::F32 | Type::F64)
        }));
    }
    written_anywhere.extend(entry.iter().copied());

    let sctx = SaveCtx {
        work,
        cfg,
        written_in_block: &written_in_block,
        written_anywhere: &written_anywhere,
        entry_scalars: &entry_scalars,
        indirectly_mutated: &indirectly_mutated,
        always_tape_loops,
    };

    let mut out: BTreeMap<BlockId, BTreeMap<usize, SavedNeed>> = BTreeMap::new();
    let mut next_slot = 0usize;

    let push_op_if_needed = |slots: &mut Vec<(usize, Type, SavedExpr)>,
                                 reused: &mut Vec<(SavedRole, usize)>,
                                 last_snap: &BTreeMap<LocalId, usize>,
                                 next_slot: &mut usize,
                                 bid: BlockId,
                                 si: usize,
                                 op: &Operand,
                                 role: SavedRole,
                                 make: fn(Operand) -> SavedExpr| -> Option<(LocalId, usize)> {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            if p.is_plain_local() {
                if let Some(&existing) = last_snap.get(&p.local) {
                    reused.push((role, existing));
                    return None;
                }
            }
            let needs_save = !p.projections.is_empty()
                || sctx.may_overwrite(bid, si, p.local)
                // Acyclic branch-local temporaries become `MaybeMoved` at the join when
                // only one arm assigns them; save them to `init_bb`-initialized slots.
                || (!sctx.always_tape_loops
                    && bid != work.entry_block
                    && p.local.index() >= work.param_count);
            if needs_save {
                let ty = place_ty(module, work, p);
                if !ty.is_scoped_borrow() && ty != Type::Unit {
                    let sid = *next_slot;
                    slots.push((sid, ty, make(op.clone())));
                    *next_slot += 1;
                    return p.is_plain_local().then_some((p.local, sid));
                }
            }
        }
        None
    };

    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut blk_needs = BTreeMap::new();
        let mut last_snap: BTreeMap<LocalId, usize> = BTreeMap::new();
        for (si, stmt) in bb.stmts.iter().enumerate() {
            let mut slots = Vec::new();
            let mut reused = Vec::new();
            let mut new_snaps: Vec<(LocalId, usize)> = Vec::new();
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    if !active_locals.contains(&place.local) {
                        let mut defs = BTreeSet::new();
                        record_stmt_defs(stmt, &mut defs);
                        for d in defs {
                            last_snap.remove(&d);
                        }
                        if work.locals[place.local.index()].ty.is_scoped_borrow() && !place.projections.is_empty() {
                            for m in &indirectly_mutated {
                                last_snap.remove(m);
                            }
                        }
                        continue;
                    }
                    // Writes through a scoped borrow may mutate any indirectly borrowed root.
                    let writes_through_borrow = work.locals[place.local.index()].ty.is_scoped_borrow()
                        && !place.projections.is_empty();
                    // Save dynamic index locals used on LHS place if mutated later.
                    for proj in &place.projections {
                        if let Projection::Index(idx) = proj {
                            if let Some(&existing) = last_snap.get(idx) {
                                reused.push((SavedRole::IndexLocal(*idx), existing));
                            } else if sctx.may_overwrite(bb.id, si, *idx) {
                                let ity = work.locals[idx.index()].ty.clone();
                                let sid = next_slot;
                                slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                                next_slot += 1;
                                new_snaps.push((*idx, sid));
                            }
                        }
                    }
                    match rvalue {
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            let l_act = op_is_active(lhs, active_locals);
                            let r_act = op_is_active(rhs, active_locals);
                            let need_l = match op {
                                BinOp::FMul | BinOp::VecMul | BinOp::VecDot | BinOp::VecCross | BinOp::MatVecMul | BinOp::MatMul | BinOp::VecScale | BinOp::FRem => r_act,
                                BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => l_act || r_act,
                                _ => false,
                            };
                            let need_r = match op {
                                BinOp::FMul | BinOp::VecMul | BinOp::VecDot | BinOp::VecCross | BinOp::MatVecMul | BinOp::MatMul | BinOp::VecScale => l_act,
                                BinOp::FDiv | BinOp::VecDiv | BinOp::FRem => l_act || r_act,
                                BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => l_act || r_act,
                                _ => false,
                            };
                            let need_y = match op {
                                BinOp::FDiv | BinOp::VecDiv => r_act,
                                BinOp::FPow => l_act || r_act,
                                _ => false,
                            };
                            if need_l {
                                if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, lhs, SavedRole::Lhs, SavedExpr::Lhs) {
                                    new_snaps.push(pair);
                                    last_snap.insert(pair.0, pair.1);
                                }
                            }
                            if need_r {
                                if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, rhs, SavedRole::Rhs, SavedExpr::Rhs) {
                                    new_snaps.push(pair);
                                }
                            }
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                            if need_y {
                                let rty = place_ty(module, work, place);
                                let sid = next_slot;
                                slots.push((sid, rty, SavedExpr::Result(place.clone())));
                                next_slot += 1;
                                if place.is_plain_local() {
                                    last_snap.insert(place.local, sid);
                                }
                            }
                            save_place_indices(lhs, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            save_place_indices(rhs, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            if op_is_active(operand, active_locals) {
                                let need_x = matches!(
                                    op,
                                    UnOp::FLog | UnOp::FLog2 | UnOp::FSin | UnOp::FCos | UnOp::FAbs | UnOp::FFloor | UnOp::FCeil | UnOp::FRound | UnOp::VecLen | UnOp::VecNormalize
                                );
                                let need_y = matches!(
                                    op,
                                    UnOp::FExp | UnOp::FTan | UnOp::FSqrt | UnOp::VecLen | UnOp::VecNormalize
                                );
                                if need_x {
                                    if let Some(pair) = push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, si, operand, SavedRole::Unary, SavedExpr::Unary) {
                                        new_snaps.push(pair);
                                    }
                                }
                                let mut defs = BTreeSet::new();
                                record_stmt_defs(stmt, &mut defs);
                                for d in defs {
                                    last_snap.remove(&d);
                                }
                                if need_y {
                                    let rty = place_ty(module, work, place);
                                    let sid = next_slot;
                                    slots.push((sid, rty, SavedExpr::Result(place.clone())));
                                    next_slot += 1;
                                    if place.is_plain_local() {
                                        last_snap.insert(place.local, sid);
                                    }
                                }
                                save_place_indices(operand, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            }
                        }
                        Rvalue::Use(op) | Rvalue::Cast { operand: op, .. } => {
                            save_place_indices(op, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                save_place_indices(op, &sctx, bb.id, si, &mut last_snap, &mut slots, &mut reused, &mut next_slot);
                            }
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                        _ => {
                            let mut defs = BTreeSet::new();
                            record_stmt_defs(stmt, &mut defs);
                            for d in defs {
                                last_snap.remove(&d);
                            }
                        }
                    }
                    // Register pre-write snaps only if `stmt` did not overwrite that local.
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(stmt, &mut defs);
                    if writes_through_borrow {
                        for m in &indirectly_mutated {
                            last_snap.remove(m);
                        }
                    }
                    for (l, sid) in new_snaps {
                        if !defs.contains(&l) && !(writes_through_borrow && indirectly_mutated.contains(&l)) {
                            last_snap.insert(l, sid);
                        } else {
                            last_snap.remove(&l);
                        }
                    }
                }
                Statement::Swap { a, b, .. } if active_locals.contains(&a.local) || active_locals.contains(&b.local) => {
                    for p in [a, b] {
                        for proj in &p.projections {
                            if let Projection::Index(idx) = proj {
                                if let Some(&existing) = last_snap.get(idx) {
                                    reused.push((SavedRole::IndexLocal(*idx), existing));
                                } else if sctx.may_overwrite(bb.id, si, *idx) {
                                    let ity = work.locals[idx.index()].ty.clone();
                                    let sid = next_slot;
                                    slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                                    next_slot += 1;
                                    last_snap.insert(*idx, sid);
                                }
                            }
                        }
                    }
                    last_snap.remove(&a.local);
                    last_snap.remove(&b.local);
                    if (work.locals[a.local.index()].ty.is_scoped_borrow() && !a.projections.is_empty())
                        || (work.locals[b.local.index()].ty.is_scoped_borrow() && !b.projections.is_empty())
                    {
                        for m in &indirectly_mutated {
                            last_snap.remove(m);
                        }
                    }
                }
                _ => {
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(stmt, &mut defs);
                    for d in defs {
                        last_snap.remove(&d);
                    }
                }
            }
            if !slots.is_empty() || !reused.is_empty() {
                blk_needs.insert(si, SavedNeed { slots, reused });
            }
        }
        // Also save input of math intrinsic calls (`FAsin`/`FAcos`).
        if let Terminator::Call { callee: Operand::FuncRef(fid), args, dst: Some(dst), .. } =
            &bb.terminator
        {
            if active_locals.contains(&dst.local)
                && module.functions.get(fid.index()).and_then(|f| f.intrinsic.as_ref()).is_some()
                && !args.is_empty()
            {
                let mut slots = Vec::new();
                let mut reused = Vec::new();
                push_op_if_needed(&mut slots, &mut reused, &last_snap, &mut next_slot, bb.id, bb.stmts.len(), &args[0], SavedRole::Unary, SavedExpr::Unary);
                if !slots.is_empty() || !reused.is_empty() {
                    blk_needs.insert(bb.stmts.len(), SavedNeed { slots, reused });
                }
            }
        }
        if !blk_needs.is_empty() {
            out.insert(bb.id, blk_needs);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn save_place_indices(
    op: &Operand,
    sctx: &SaveCtx<'_>,
    bid: BlockId,
    si: usize,
    last_snap: &mut BTreeMap<LocalId, usize>,
    slots: &mut Vec<(usize, Type, SavedExpr)>,
    reused: &mut Vec<(SavedRole, usize)>,
    next_slot: &mut usize,
) {
    if let Operand::Copy(p) | Operand::Move(p) = op {
        for proj in &p.projections {
            if let Projection::Index(idx) = proj {
                if let Some(&existing) = last_snap.get(idx) {
                    reused.push((SavedRole::IndexLocal(*idx), existing));
                } else if sctx.may_overwrite(bid, si, *idx) {
                    let ity = sctx.work.locals[idx.index()].ty.clone();
                    let sid = *next_slot;
                    slots.push((sid, ity, SavedExpr::IndexLocal(*idx)));
                    *next_slot += 1;
                    last_snap.insert(*idx, sid);
                }
            }
        }
    }
}

pub(super) fn op_is_active(op: &Operand, active: &BTreeSet<LocalId>) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => active.contains(&p.local),
        _ => false,
    }
}

pub(super) fn place_ty(module: &Module, func: &Function, p: &Place) -> Type {
    crate::passes::verify::place_type(module, func, p)
        .map(|(t, _)| t)
        .unwrap_or(Type::Unit)
}

pub(super) fn op_ty(module: &Module, func: &Function, op: &Operand) -> Type {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_ty(module, func, p),
        Operand::Const(c) => c.ty(),
        Operand::FuncRef(fid) => module
            .functions
            .get(fid.index())
            .map(|f| f.ret_ty.clone())
            .unwrap_or(Type::Unit),
    }
}
