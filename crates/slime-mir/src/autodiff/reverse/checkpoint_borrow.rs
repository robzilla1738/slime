//! Scoped-borrow resolution and reverse block emission for bounded-memory checkpointing.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{Function, Module, Operand, Place, Projection, Rvalue, Statement};
use crate::types::{BlockId, LocalId, Type};

use super::super::cfg::{record_term_defs, CfgInfo};
use super::super::derivatives::EmitCtx;
use super::super::types::{emit_accum_into, emit_zero_value, TangentMap};
use super::super::AutodiffError;
use super::analysis::{place_ty, record_term_reads};
use super::borrow::{
    check_ambiguous_borrow_use, collect_stmt_borrow_uses, compute_borrow_block_ins,
    project_borrow_place, reachable_rpo, resolve_src_adj, snapshot_borrow_env, step_slot_binding,
    BorrowAdj, ImmFlush, ShadowBind,
};
use super::checkpoint_multi::MultiCtx;
use super::emit::{emit_rev_intrinsic_call, emit_reverse_stmt};
use super::{RevBlockState, SavedBundle};

pub(super) struct BlockBorrowCtx {
    pub(super) stmt_borrow_env: BTreeMap<(BlockId, usize), BTreeMap<LocalId, BorrowAdj>>,
    pub(super) term_borrow_env: BTreeMap<BlockId, BTreeMap<LocalId, BorrowAdj>>,
    pub(super) imm_flushes: BTreeMap<(BlockId, usize), ImmFlush>,
    pub(super) rev_stmt_shadows: BTreeMap<(BlockId, usize), Vec<ShadowBind>>,
    pub(super) rev_term_shadows: BTreeMap<BlockId, Vec<ShadowBind>>,
    pub(super) imm_flush_locals: Vec<LocalId>,
}


#[allow(clippy::too_many_arguments)]
pub(super) fn collect_borrow_ctx(
    module: &mut Module,
    orig: &Function,
    work: &Function,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    adj_local: &BTreeMap<LocalId, LocalId>,
    col_view_adjs: &BTreeMap<(LocalId, u32), LocalId>,
    out: &mut Function,
    tmap: &mut TangentMap,
    local_offset: u32,
) -> Result<BlockBorrowCtx, AutodiffError> {
    let map_local = |l: LocalId| -> LocalId {
        if l.index() < work.param_count {
            l
        } else {
            LocalId(l.0 + local_offset)
        }
    };
    let mut block_uses: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        for stmt in &bb.stmts {
            if let Statement::Assign { place, .. } = stmt {
                block_uses.entry(place.local).or_default().insert(bb.id);
            }
            for u in collect_stmt_borrow_uses(stmt) {
                block_uses.entry(u).or_default().insert(bb.id);
            }
        }
        let mut tdefs = BTreeSet::new();
        record_term_defs(&bb.terminator, &mut tdefs);
        for l in tdefs {
            block_uses.entry(l).or_default().insert(bb.id);
        }
        let mut tr = Vec::new();
        record_term_reads(&bb.terminator, &mut tr);
        for u in tr {
            block_uses.entry(u).or_default().insert(bb.id);
        }
    }

    let borrow_block_ins = compute_borrow_block_ins(module, work, cfg, active_locals, adj_local, col_view_adjs);
    let mut stmt_borrow_env: BTreeMap<(BlockId, usize), BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut term_borrow_env: BTreeMap<BlockId, BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut resolved_sites: BTreeMap<(BlockId, usize), BorrowAdj> = BTreeMap::new();
    let mut imm_flushes: BTreeMap<(BlockId, usize), ImmFlush> = BTreeMap::new();
    let mut imm_flush_locals: Vec<LocalId> = Vec::new();
    let mut shadow_binds: Vec<ShadowBind> = Vec::new();
    let mut shadow_aid_set: BTreeSet<LocalId> = BTreeSet::new();

    for bid in reachable_rpo(work, cfg) {
        let bb = &work.blocks[bid.index()];
        let mut env = borrow_block_ins.get(&bb.id).cloned().unwrap_or_default();
        for (si, stmt) in bb.stmts.iter().enumerate() {
            let uses = collect_stmt_borrow_uses(stmt);
            check_ambiguous_borrow_use(&uses, active_locals, &env, &orig.name, stmt.span())?;
            let snap = snapshot_borrow_env(&uses, &env, &resolved_sites, &orig.name, stmt.span())?;
            if !snap.is_empty() {
                stmt_borrow_env.insert((bb.id, si), snap);
            }
            if let Statement::Assign { place, rvalue, .. } = stmt {
                if place.is_plain_local() && active_locals.contains(&place.local) {
                    let pty = place_ty(module, work, place);
                    if pty.is_scoped_borrow() {
                        match rvalue {
                            Rvalue::Subslice { .. } => {
                                return Err(AutodiffError::new(
                                    "E_AD_ALIASED_VIEW",
                                    "subslice cannot be safely reversed under MemoryBudget::Bytes",
                                    &orig.name,
                                    stmt.span(),
                                ));
                            }
                            Rvalue::Borrow { mutable, place: src } => {
                                let single_block = block_uses
                                    .get(&place.local)
                                    .is_none_or(|bs| bs.len() <= 1);
                                if !single_block {
                                    return Err(AutodiffError::new(
                                        "E_AD_BUDGET_EXCEEDED",
                                        "cross-block borrow cannot be checkpointed under MemoryBudget::Bytes",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                if cfg.in_loop.contains(&bb.id)
                                    && src.projections.iter().any(|pr| matches!(pr, Projection::Index(_)))
                                {
                                    return Err(AutodiffError::new(
                                        "E_AD_BUDGET_EXCEEDED",
                                        "loop-internal borrow with dynamic index projection cannot be checkpointed under MemoryBudget::Bytes",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                let src_adj = resolve_src_adj(src.local, &env, &resolved_sites, adj_local, &orig.name, stmt.span())?;
                                if let Some(d_src) = src_adj {
                                    let mut dummy_caps = Vec::new();
                                    let mut dummy_map = BTreeMap::new();
                                    let projs = project_borrow_place(
                                        module,
                                        work,
                                        &orig.name,
                                        stmt.span(),
                                        bb.id,
                                        si,
                                        src,
                                        d_src.is_owned_value,
                                        &map_local,
                                        out,
                                        tmap,
                                        &mut dummy_caps,
                                        &mut dummy_map,
                                    )?;
                                    if !dummy_caps.is_empty() {
                                        return Err(AutodiffError::new(
                                            "E_AD_BUDGET_EXCEEDED",
                                            "dynamic borrow index projection cannot be checkpointed under MemoryBudget::Bytes",
                                            &orig.name,
                                            stmt.span(),
                                        ));
                                    }
                                    let parent_aid = shadow_aid_set.contains(&d_src.local).then_some(d_src.local);
                                    let imm_inner_dty = if !*mutable {
                                        if let Type::Ref { mutable: false, inner } = &pty {
                                            tmap.value_tangent_type(module, inner)
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    if !*mutable {
                                        if let Some(d_inner) = imm_inner_dty {
                                            let aid = out.add_local(
                                                format!("adj_imm_{}_{}", place.local.0, si),
                                                d_inner.clone(),
                                                true,
                                                stmt.span(),
                                            );
                                            imm_flush_locals.push(aid);
                                            imm_flushes.insert(
                                                (bb.id, si),
                                                ImmFlush {
                                                    aid,
                                                    ty: d_inner,
                                                    dst: Place { local: d_src.local, projections: projs },
                                                    parent_aid,
                                                },
                                            );
                                            resolved_sites.insert(
                                                (bb.id, si),
                                                BorrowAdj { local: aid, is_owned_value: true },
                                            );
                                        }
                                    } else {
                                        let dty = out.locals[d_src.local.index()].ty.clone();
                                        let target_ty = tmap.value_tangent_type(module, &pty).unwrap_or(Type::Ref {
                                            mutable: true,
                                            inner: Box::new(dty),
                                        });
                                        let target_ty = match target_ty {
                                            Type::Ref { inner, .. } => Type::Ref { mutable: true, inner },
                                            other => other,
                                        };
                                        let aid = out.add_local(
                                            format!("adj_ref_{}_{}", place.local.0, si),
                                            target_ty,
                                            true,
                                            stmt.span(),
                                        );
                                        shadow_aid_set.insert(aid);
                                        shadow_binds.push(ShadowBind {
                                            def_bb: bb.id,
                                            def_si: si,
                                            aid,
                                            parent_aid,
                                            rv: Rvalue::Borrow {
                                                mutable: true,
                                                place: Place { local: d_src.local, projections: projs },
                                            },
                                        });
                                        resolved_sites.insert(
                                            (bb.id, si),
                                            BorrowAdj { local: aid, is_owned_value: false },
                                        );
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            step_slot_binding(module, work, active_locals, col_view_adjs, (bb.id, si), stmt, &mut env);
        }
        let mut t_reads = Vec::new();
        record_term_reads(&bb.terminator, &mut t_reads);
        check_ambiguous_borrow_use(&t_reads, active_locals, &env, &orig.name, bb.terminator.span())?;
        let tsnap = snapshot_borrow_env(&t_reads, &env, &resolved_sites, &orig.name, bb.terminator.span())?;
        if !tsnap.is_empty() {
            term_borrow_env.insert(bb.id, tsnap);
        }
    }

    // Fail closed if any local borrow adjoint (including `Rvalue::Use` move/copy aliases)
    // escapes its defining block; checkpointed reverse mode only emits block-local borrows.
    let mut def_bb_of: BTreeMap<LocalId, BlockId> = shadow_binds
        .iter()
        .map(|sb| (sb.aid, sb.def_bb))
        .collect();
    for (&(b, _), fl) in &imm_flushes {
        def_bb_of.insert(fl.aid, b);
    }
    let check_local_aid = |b: BlockId, aid: LocalId| -> Result<(), AutodiffError> {
        if let Some(&db) = def_bb_of.get(&aid) {
            if b != db {
                return Err(AutodiffError::new(
                    "E_AD_BUDGET_EXCEEDED",
                    "cross-block borrow alias cannot be checkpointed under MemoryBudget::Bytes",
                    &orig.name,
                    orig.span,
                ));
            }
        }
        Ok(())
    };
    for (&(b, _), env) in &stmt_borrow_env {
        for ba in env.values() {
            check_local_aid(b, ba.local)?;
        }
    }
    for (&b, env) in &term_borrow_env {
        for ba in env.values() {
            check_local_aid(b, ba.local)?;
        }
    }
    for (&(b, _), fl) in &imm_flushes {
        if let Some(pid) = fl.parent_aid {
            check_local_aid(b, pid)?;
        }
    }
    for sb in &shadow_binds {
        if let Some(pid) = sb.parent_aid {
            check_local_aid(sb.def_bb, pid)?;
        }
    }

    // Schedule each shadow bind immediately before its last reverse use within the block
    // (or before the block terminator if used only there).
    let mut last_use: BTreeMap<(BlockId, LocalId), usize> = BTreeMap::new();
    let mut used_in_term: BTreeSet<(BlockId, LocalId)> = BTreeSet::new();
    for (&(b, si), env) in &stmt_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                last_use
                    .entry((b, ba.local))
                    .and_modify(|prev| *prev = (*prev).max(si))
                    .or_insert(si);
            }
        }
    }
    for (&b, env) in &term_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                used_in_term.insert((b, ba.local));
            }
        }
    }
    for (&(b, si), fl) in &imm_flushes {
        if let Some(pid) = fl.parent_aid {
            if shadow_aid_set.contains(&pid) {
                last_use
                    .entry((b, pid))
                    .and_modify(|prev| *prev = (*prev).max(si))
                    .or_insert(si);
            }
        }
    }
    // Propagate `last_use` and `used_in_term` from child `ShadowBind`s to their `parent_aid`
    // so parent refs are emitted before child reborrows in reverse order.
    let mut changed = true;
    while changed {
        changed = false;
        for sb in &shadow_binds {
            let Some(pa) = sb.parent_aid else {
                continue;
            };
            if !shadow_aid_set.contains(&pa) {
                continue;
            }
            if used_in_term.contains(&(sb.def_bb, sb.aid))
                && used_in_term.insert((sb.def_bb, pa))
            {
                changed = true;
            }
            if let Some(&csi) = last_use.get(&(sb.def_bb, sb.aid)) {
                let slot = last_use.entry((sb.def_bb, pa)).or_insert(csi);
                if csi > *slot {
                    *slot = csi;
                    changed = true;
                }
            }
        }
    }
    let mut rev_stmt_shadows: BTreeMap<(BlockId, usize), Vec<ShadowBind>> = BTreeMap::new();
    let mut rev_term_shadows: BTreeMap<BlockId, Vec<ShadowBind>> = BTreeMap::new();
    for sb in shadow_binds {
        if used_in_term.contains(&(sb.def_bb, sb.aid)) {
            rev_term_shadows.entry(sb.def_bb).or_default().push(sb);
        } else if let Some(&usi) = last_use.get(&(sb.def_bb, sb.aid)) {
            rev_stmt_shadows.entry((sb.def_bb, usi)).or_default().push(sb);
        }
    }
    for list in rev_stmt_shadows.values_mut() {
        list.sort_by_key(|sb| sb.def_si);
    }
    for list in rev_term_shadows.values_mut() {
        list.sort_by_key(|sb| sb.def_si);
    }

    Ok(BlockBorrowCtx {
        stmt_borrow_env,
        term_borrow_env,
        imm_flushes,
        rev_stmt_shadows,
        rev_term_shadows,
        imm_flush_locals,
    })
}


pub(super) fn emit_rev_block(
    mctx: &MultiCtx<'_>,
    b: BlockId,
    load_saved: &impl Fn(usize) -> Option<Operand>,
    ctx: &mut EmitCtx<'_>,
) {
    let bb = &mctx.work.blocks[b.index()];
    let b_needs = mctx.needs.get(&b);
    let map_local = |l: LocalId| mctx.map_local(l);

    if let Some(sbs) = mctx.borrow.rev_term_shadows.get(&b) {
        for sb in sbs {
            ctx.assign(Place::local(sb.aid), sb.rv.clone());
        }
    }
    emit_rev_intrinsic_call(
        mctx.module,
        mctx.work,
        bb,
        b_needs,
        load_saved,
        mctx.active_locals,
        mctx.adj_local,
        mctx.borrow.term_borrow_env.get(&b),
        &map_local,
        mctx.tmap,
        ctx,
    );

    let empty = BTreeSet::new();
    let cur_block_locals = mctx.rev_info.block_local_adjs.get(&b).unwrap_or(&empty);
    let mut rstate = RevBlockState {
        info: mctx.rev_info,
        bb_stmts: &bb.stmts,
        cur_si: 0,
        cur_block_locals,
        zero_adjs: cur_block_locals.clone(),
        aliases: BTreeMap::new(),
    };
    for (si, stmt) in bb.stmts.iter().enumerate().rev() {
        rstate.cur_si = si;
        if let Some(sbs) = mctx.borrow.rev_stmt_shadows.get(&(b, si)) {
            for sb in sbs {
                ctx.assign(Place::local(sb.aid), sb.rv.clone());
            }
        }
        if let Some(fl) = mctx.borrow.imm_flushes.get(&(b, si)) {
            emit_accum_into(
                mctx.module,
                ctx.func,
                ctx.cur_bb,
                fl.dst.clone(),
                &fl.ty,
                Operand::copy_local(fl.aid),
                false,
                stmt.span(),
            );
            let z = emit_zero_value(mctx.module, ctx.func, ctx.cur_bb, &fl.ty, stmt.span());
            ctx.assign(Place::local(fl.aid), Rvalue::Use(z));
        } else {
            let saved = SavedBundle::from_need(b_needs.and_then(|m| m.get(&si)), load_saved);
            emit_reverse_stmt(
                mctx.module,
                mctx.work,
                stmt,
                mctx.active_locals,
                mctx.adj_local,
                mctx.borrow.stmt_borrow_env.get(&(b, si)),
                &map_local,
                &saved,
                mctx.tmap,
                &mut rstate,
                ctx,
            );
        }
    }
}
