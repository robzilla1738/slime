//! General reverse-mode VJP/grad emission (acyclic stack locals and taped loops).

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AggregateKind, ConstValue, Function, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator,
};
use crate::span::Span;
use crate::types::{BlockId, LocalId, Type};

use super::super::budget::{storage_bytes, tape_bytes};
use super::super::cfg::{record_stmt_defs, record_term_defs, CfgInfo};
use super::super::derivatives::EmitCtx;
use super::super::effects::DiffPlan;
use super::super::types::{emit_accum_into, emit_zero_value, scalar_one, TangentMap};
use super::super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats};
use super::analysis::{
    analyze_rev_block_info, collect_indirectly_mutated_locals, collect_saved_needs, op_ty,
    place_ty, record_term_reads,
};
use super::borrow::{
    check_ambiguous_borrow_use, collect_stmt_borrow_uses, compute_borrow_block_ins,
    project_borrow_place, reachable_rpo, resolve_src_adj, snapshot_borrow_env, step_slot_binding,
    BorrowAdj, ImmFlush, ShadowBind, ShadowEntry,
};
use super::counted::CountedTape;
use super::emit::{
    copy_saved_operand, emit_pack_return, emit_rev_intrinsic_call, emit_reverse_stmt, emit_zero_struct,
    map_operand, map_place, remap_stmt_basic,
};
use super::{
    add_columns_type, add_frame_struct, build_return_type, setup_reverse_params_and_adjoints,
    BlockTape, RevBlockState, RevSetup, SavedBundle, SavedExpr,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_general_reverse(
    module: &mut Module,
    orig: &Function,
    work: &Function,
    ret_local: LocalId,
    exit_bb: BlockId,
    cfg: &CfgInfo,
    active_locals: &BTreeSet<LocalId>,
    gen_name: &str,
    options: &AutodiffOptions,
    plan: &DiffPlan,
    tmap: &mut TangentMap,
) -> Result<AutodiffReport, AutodiffError> {
    let span = orig.span;
    let has_loops = !cfg.loops.is_empty();
    let needs = collect_saved_needs(module, work, cfg, active_locals, has_loops);
    let stored_values: usize = needs.values().flat_map(|m| m.values()).map(|n| n.slots.len()).sum();

    let (combined_ret, grad_tys) = build_return_type(module, work, plan, tmap);
    let mut out = Function::new(gen_name.to_owned(), combined_ret.clone(), span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;

    let RevSetup { seed_param, adj_local, col_view_adjs, local_offset, adj_to_zero } =
        setup_reverse_params_and_adjoints(module, work, options, plan, tmap, &mut out, active_locals);
    let map_local = |l: LocalId| -> LocalId {
        if l.index() < work.param_count {
            l
        } else {
            LocalId(l.0 + local_offset)
        }
    };

    // Track per-binding scoped borrow adjoints across reassignments and CFG joins.
    // Immutable `&T` borrows get owned value accumulators flushed at their binding site
    // so simultaneously live shared aliases never create overlapping `&mut` shadow loans.
    let borrow_block_ins = compute_borrow_block_ins(module, work, cfg, active_locals, &adj_local, &col_view_adjs);
    let mut resolved_sites: BTreeMap<(BlockId, usize), BorrowAdj> = BTreeMap::new();
    let mut stmt_borrow_env: BTreeMap<(BlockId, usize), BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut term_borrow_env: BTreeMap<BlockId, BTreeMap<LocalId, BorrowAdj>> = BTreeMap::new();
    let mut shadow_binds: Vec<ShadowBind> = Vec::new();
    let mut shadow_aid_set: BTreeSet<LocalId> = BTreeSet::new();
    let mut imm_flushes: BTreeMap<(BlockId, usize), ImmFlush> = BTreeMap::new();
    let mut imm_borrow_flush_locals: Vec<LocalId> = Vec::new();
    let mut shadow_captures: BTreeMap<(BlockId, usize), Vec<(LocalId, Operand)>> = BTreeMap::new();
    let mut shadow_capture_locals: Vec<LocalId> = Vec::new();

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
                if place.is_plain_local() {
                    let pty = place_ty(module, work, place);
                    if pty.is_scoped_borrow() && active_locals.contains(&place.local) {
                        match rvalue {
                            Rvalue::Borrow { mutable, place: src } => {
                                if has_loops
                                    && cfg.in_loop.contains(&bb.id)
                                    && src.projections.iter().any(|p| matches!(p, Projection::Index(_)))
                                {
                                    return Err(AutodiffError::new(
                                        "E_AD_ALIASED_VIEW",
                                        "indexed borrow created inside a loop cannot be safely reversed",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                let src_adj = resolve_src_adj(src.local, &env, &resolved_sites, &adj_local, &orig.name, stmt.span())?;
                                if let Some(d_src) = src_adj {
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
                                        &mut out,
                                        tmap,
                                        &mut shadow_capture_locals,
                                        &mut shadow_captures,
                                    )?;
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
                                    if let Some(d_inner) = imm_inner_dty {
                                        let aid = out.add_local(
                                            format!("adj_imm_{}_{}", place.local.0, si),
                                            d_inner.clone(),
                                            true,
                                            stmt.span(),
                                        );
                                        imm_borrow_flush_locals.push(aid);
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
                            Rvalue::Subslice { place: src, start, end, .. } => {
                                if has_loops && cfg.in_loop.contains(&bb.id) {
                                    return Err(AutodiffError::new(
                                        "E_AD_ALIASED_VIEW",
                                        "subslice created inside a loop cannot be safely reversed",
                                        &orig.name,
                                        stmt.span(),
                                    ));
                                }
                                let src_adj = resolve_src_adj(src.local, &env, &resolved_sites, &adj_local, &orig.name, stmt.span())?;
                                if let Some(d_src) = src_adj {
                                    let target_ty = tmap.value_tangent_type(module, &pty).unwrap_or(pty.clone());
                                    let target_ty = match target_ty {
                                        Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                                        other => other,
                                    };
                                    let aid = out.add_local(
                                        format!("adj_sub_{}_{}", place.local.0, si),
                                        target_ty,
                                        true,
                                        stmt.span(),
                                    );
                                    let mut cap_bound = |op: &Operand, tag: &str| -> Operand {
                                        match op {
                                            Operand::Copy(_) | Operand::Move(_) => {
                                                let bty = op_ty(module, work, op);
                                                let cap = out.add_local(tag, bty, true, stmt.span());
                                                shadow_capture_locals.push(cap);
                                                shadow_captures
                                                    .entry((bb.id, si))
                                                    .or_default()
                                                    .push((cap, map_operand(op, &map_local)));
                                                Operand::copy_local(cap)
                                            }
                                            other => map_operand(other, &map_local),
                                        }
                                    };
                                    let cap_start = cap_bound(start, "__ad_sub_s");
                                    let cap_end = cap_bound(end, "__ad_sub_e");
                                    let parent_aid = shadow_aid_set.contains(&d_src.local).then_some(d_src.local);
                                    shadow_aid_set.insert(aid);
                                    shadow_binds.push(ShadowBind {
                                        def_bb: bb.id,
                                        def_si: si,
                                        aid,
                                        parent_aid,
                                        rv: Rvalue::Subslice {
                                            place: Place::local(d_src.local),
                                            start: cap_start,
                                            end: cap_end,
                                            mutable: true,
                                        },
                                    });
                                    resolved_sites.insert(
                                        (bb.id, si),
                                        BorrowAdj { local: aid, is_owned_value: false },
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            step_slot_binding(module, work, active_locals, &col_view_adjs, (bb.id, si), stmt, &mut env);
        }
        let mut t_reads = Vec::new();
        record_term_reads(&bb.terminator, &mut t_reads);
        check_ambiguous_borrow_use(&t_reads, active_locals, &env, &orig.name, bb.terminator.span())?;
        let tsnap = snapshot_borrow_env(&t_reads, &env, &resolved_sites, &orig.name, bb.terminator.span())?;
        if !tsnap.is_empty() {
            term_borrow_env.insert(bb.id, tsnap);
        }
    }

    // Allocate either scalar saved locals (acyclic) or bundled `Columns<Frame>` tapes (loops).
    let mut scalar_saved: BTreeMap<usize, LocalId> = BTreeMap::new();
    let mut block_tape: BTreeMap<BlockId, BlockTape> = BTreeMap::new();
    let mut tapes_to_drop: Vec<LocalId> = Vec::new();
    let mut tape_bytes_est = 0usize;
    let mut counted = None;

    for (&bid, bmap) in &needs {
        if has_loops && cfg.in_loop.contains(&bid) {
            let mut field_tys = Vec::new();
            let mut slot_to_field = BTreeMap::new();
            for need in bmap.values() {
                for (slot_id, ty, _) in &need.slots {
                    slot_to_field.insert(*slot_id, field_tys.len() as u32);
                    field_tys.push(ty.clone());
                }
            }
            let sid = add_frame_struct(module, format!("__ad_fr_{}_{}_{}", orig.id.0, bid.0, module.structs.len()), &field_tys, span);
            let tape_l = if let Some(plan) = CountedTape::plan(module, work, cfg, bid, sid, &mut out) {
                counted = Some(plan);
                let ty = Type::Array(Box::new(Type::Struct(sid)), plan.len);
                tape_bytes_est += storage_bytes(module, &ty);
                out.add_local(format!("__ad_tape_{}", bid.0), ty, true, span)
            } else {
                tape_bytes_est += storage_bytes(module, &Type::Struct(sid));
                let etid = add_columns_type(module, &format!("__ad_tp_{}_{}_{}", orig.id.0, bid.0, module.table_types.len()), Type::Struct(sid));
                let tape = out.add_local(format!("__ad_tape_{}", bid.0), Type::Columns(etid), true, span);
                tapes_to_drop.push(tape);
                tape
            };
            block_tape.insert(bid, (tape_l, sid, slot_to_field, field_tys));
        } else {
            for need in bmap.values() {
                for (slot_id, ty, _) in &need.slots {
                    let lid = out.add_local(format!("__ad_sv_{slot_id}"), ty.clone(), true, span);
                    scalar_saved.insert(*slot_id, lid);
                }
            }
        }
    }

    // Predecessor tracking only for reachable blocks with >= 2 reachable predecessors
    // (or `entry_block` itself when a back-edge targets entry!).
    let mut pred_tape: Option<LocalId> = None;
    let mut pred_local: BTreeMap<BlockId, LocalId> = BTreeMap::new();
    let mut multi_pred_blocks: BTreeSet<BlockId> = BTreeSet::new();
    let entry_has_loop_back = cfg.preds[work.entry_block.index()]
        .iter()
        .any(|p| cfg.reachable[p.index()]);
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let rpred_cnt = cfg.preds[bb.id.index()]
            .iter()
            .filter(|p| cfg.reachable[p.index()])
            .count();
        let needs_tag = if bb.id == work.entry_block {
            entry_has_loop_back
        } else {
            rpred_cnt >= 2
        };
        if needs_tag && !counted.is_some_and(|c| c.header == bb.id) {
            multi_pred_blocks.insert(bb.id);
            if !has_loops {
                let pl = out.add_local(format!("__ad_pred_{}", bb.id.0), Type::U32, true, span);
                pred_local.insert(bb.id, pl);
            }
        }
    }
    if has_loops && !multi_pred_blocks.is_empty() {
        let etid = add_columns_type(module, &format!("__ad_pt_{}", module.table_types.len()), Type::U32);
        let pt = out.add_local("__ad_pred_tape", Type::Columns(etid), true, span);
        tapes_to_drop.push(pt);
        pred_tape = Some(pt);
    }

    let retained = scalar_saved.values().chain(pred_local.values()).chain(shadow_capture_locals.iter());
    let fixed = tape_bytes(module, orig, retained.map(|id| &out.locals[id.index()].ty))?;
    options.memory_budget.reserve(fixed, &orig.name, span)?;
    tape_bytes_est = tape_bytes_est.saturating_add(fixed);

    // Compute per-block reverse analysis (block-local adjoints + def/use counts).
    let rev_info = analyze_rev_block_info(work, cfg, ret_local, active_locals, &adj_local);
    let empty_block_locals = BTreeSet::new();
    let single_block_fast = work.blocks.len() == 1 && !has_loops;
    let ret_adj_opt = if ret_local.index() >= work.param_count && !rev_info.borrowed_locals.contains(&ret_local) {
        adj_local.get(&ret_local).copied()
    } else {
        None
    };
    let used_single_block_adjs: BTreeSet<LocalId> = if single_block_fast {
        let bl = rev_info.block_local_adjs.get(&work.entry_block).unwrap_or(&empty_block_locals);
        adj_local
            .iter()
            .filter_map(|(&orig_l, &aid)| {
                (bl.contains(&aid) && rev_info.use_counts.get(&orig_l).copied().unwrap_or(0) > 0)
                    .then_some(aid)
            })
            .collect()
    } else {
        BTreeSet::new()
    };

    // Entry init block: allocate any Columns tapes, initialize scalar saved locals, and zero value adjoints.
    let init_bb = out.add_block();
    out.entry_block = init_bb;
    for (&bid, &(tape_l, sid, _, _)) in &block_tape {
        if let Some(plan) = counted.filter(|c| c.body == bid) {
            let zero = emit_zero_struct(module, &mut out, init_bb, sid, span);
            let mut ctx = EmitCtx::new(&mut out, init_bb, span);
            ctx.assign(Place::local(tape_l), Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::Struct(sid)),
                operands: vec![zero; plan.len as usize],
            });
            ctx.assign(Place::local(plan.cursor), Rvalue::Use(Operand::Const(ConstValue::U32(plan.len))));
        } else if let Type::Columns(etid) = out.locals[tape_l.index()].ty {
            out.blocks[init_bb.index()].push(Statement::Assign {
                place: Place::local(tape_l),
                rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(16)) },
                span,
            });
        }
    }
    if let Some(pt) = pred_tape {
        if let Type::Columns(etid) = out.locals[pt.index()].ty {
            out.blocks[init_bb.index()].push(Statement::Assign {
                place: Place::local(pt),
                rvalue: Rvalue::ColumnsNew { elem_type: etid, capacity: Operand::Const(ConstValue::U32(16)) },
                span,
            });
        }
    }
    for &lid in scalar_saved
        .values()
        .chain(shadow_capture_locals.iter())
        .chain(imm_borrow_flush_locals.iter())
    {
        let ty = out.locals[lid.index()].ty.clone();
        let z = emit_zero_value(module, &mut out, init_bb, &ty, span);
        out.blocks[init_bb.index()].push(Statement::Assign {
            place: Place::local(lid),
            rvalue: Rvalue::Use(z),
            span,
        });
    }
    for &aid in &adj_to_zero {
        if Some(aid) == ret_adj_opt || used_single_block_adjs.contains(&aid) {
            continue;
        }
        let dty = out.locals[aid.index()].ty.clone();
        let z = emit_zero_value(module, &mut out, init_bb, &dty, span);
        out.blocks[init_bb.index()].push(Statement::Assign {
            place: Place::local(aid),
            rvalue: Rvalue::Use(z),
            span,
        });
    }

    let fwd_blocks: Vec<BlockId> = (0..work.blocks.len()).map(|_| out.add_block()).collect();
    let rev_blocks: Vec<BlockId> = (0..work.blocks.len()).map(|_| out.add_block()).collect();
    let epilogue_bb = out.add_block();

    if entry_has_loop_back {
        if let Some(pt) = pred_tape {
            out.blocks[init_bb.index()].push(Statement::ColumnsPush {
                columns: Place::local(pt),
                value: Operand::Const(ConstValue::U32(u32::MAX)),
                span,
            });
        }
    }
    out.blocks[init_bb.index()].set_term(Terminator::Goto(fwd_blocks[work.entry_block.index()]));

    // Emit forward pass blocks.
    // Scope single-block non-loop shadow borrows per binding right before their first reverse use
    // (propagating to parent shadows so parents always initialize before children).
    let mut aid_blocks: BTreeMap<LocalId, BTreeSet<BlockId>> = BTreeMap::new();
    let mut aid_last_stmt: BTreeMap<(LocalId, BlockId), usize> = BTreeMap::new();
    let mut aid_in_term: BTreeSet<(LocalId, BlockId)> = BTreeSet::new();
    for (&(b, si), env) in &stmt_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                aid_blocks.entry(ba.local).or_default().insert(b);
                let slot = aid_last_stmt.entry((ba.local, b)).or_insert(si);
                *slot = (*slot).max(si);
            }
        }
    }
    for (&b, env) in &term_borrow_env {
        for ba in env.values() {
            if shadow_aid_set.contains(&ba.local) {
                aid_blocks.entry(ba.local).or_default().insert(b);
                aid_in_term.insert((ba.local, b));
            }
        }
    }
    for (&(b, si), flush) in &imm_flushes {
        if let Some(pa) = flush.parent_aid {
            aid_blocks.entry(pa).or_default().insert(b);
            let slot = aid_last_stmt.entry((pa, b)).or_insert(si);
            *slot = (*slot).max(si);
        }
    }
    let def_site_of: BTreeMap<LocalId, (BlockId, usize)> = shadow_binds.iter().map(|sb| (sb.aid, (sb.def_bb, sb.def_si))).collect();
    let mut force_fwd: BTreeSet<LocalId> = BTreeSet::new();
    let is_local_shadow = |aid: LocalId, blocks: &BTreeMap<LocalId, BTreeSet<BlockId>>, fwd: &BTreeSet<LocalId>| {
        !fwd.contains(&aid)
            && def_site_of.get(&aid).is_some_and(|&(db, dsi)| {
                !(has_loops && cfg.in_loop.contains(&db) && shadow_captures.contains_key(&(db, dsi)))
                    && blocks.get(&aid).is_some_and(|bs| bs.len() == 1 && bs.contains(&db))
            })
    };
    let mut changed = true;
    while changed {
        changed = false;
        for sb in &shadow_binds {
            let Some(pa) = sb.parent_aid else {
                continue;
            };
            if let Some(child_bs) = aid_blocks.get(&sb.aid).cloned() {
                let parent_bs = aid_blocks.entry(pa).or_default();
                for b in child_bs {
                    if parent_bs.insert(b) {
                        changed = true;
                    }
                }
            }
            if is_local_shadow(sb.aid, &aid_blocks, &force_fwd) {
                if aid_in_term.contains(&(sb.aid, sb.def_bb)) && aid_in_term.insert((pa, sb.def_bb)) {
                    changed = true;
                }
                if let Some(&csi) = aid_last_stmt.get(&(sb.aid, sb.def_bb)) {
                    let slot = aid_last_stmt.entry((pa, sb.def_bb)).or_insert(csi);
                    if csi > *slot {
                        *slot = csi;
                        changed = true;
                    }
                }
            } else if force_fwd.insert(pa) {
                changed = true;
            }
        }
    }

    let mut shadow_by_pos: BTreeMap<(BlockId, usize), (LocalId, Rvalue)> = BTreeMap::new();
    let mut rev_stmt_shadows_raw: BTreeMap<(BlockId, usize), Vec<ShadowEntry>> = BTreeMap::new();
    let mut rev_term_shadows_raw: BTreeMap<BlockId, Vec<ShadowEntry>> = BTreeMap::new();
    for sb in shadow_binds {
        if is_local_shadow(sb.aid, &aid_blocks, &force_fwd) {
            if aid_in_term.contains(&(sb.aid, sb.def_bb)) {
                rev_term_shadows_raw
                    .entry(sb.def_bb)
                    .or_default()
                    .push((sb.def_si, sb.aid, sb.rv));
            } else if let Some(&use_si) = aid_last_stmt.get(&(sb.aid, sb.def_bb)) {
                rev_stmt_shadows_raw
                    .entry((sb.def_bb, use_si))
                    .or_default()
                    .push((sb.def_si, sb.aid, sb.rv));
            }
        } else {
            shadow_by_pos.insert((sb.def_bb, sb.def_si), (sb.aid, sb.rv));
        }
    }
    let rev_stmt_shadows: BTreeMap<(BlockId, usize), Vec<(LocalId, Rvalue)>> = rev_stmt_shadows_raw
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by_key(|(def_si, _, _)| *def_si);
            (k, v.into_iter().map(|(_, aid, rv)| (aid, rv)).collect())
        })
        .collect();
    let rev_term_shadows: BTreeMap<BlockId, Vec<(LocalId, Rvalue)>> = rev_term_shadows_raw
        .into_iter()
        .map(|(k, mut v)| {
            v.sort_by_key(|(def_si, _, _)| *def_si);
            (k, v.into_iter().map(|(_, aid, rv)| (aid, rv)).collect())
        })
        .collect();

    let indirectly_mutated = collect_indirectly_mutated_locals(work);
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut cur_bb = fwd_blocks[bb.id.index()];
        let b_needs = needs.get(&bb.id);
        let b_tape = block_tape.get(&bb.id);
        let mut frame_ops: BTreeMap<usize, Operand> = BTreeMap::new();
        // Once the last needed value exists, pack the frame before any
        // later writes or the final induction step. The proven induction
        // value itself is the forward index. No second counter is needed.
        let indexed = counted.filter(|c| c.body == bb.id);
        let pack_end = indexed.and_then(|_| b_needs?.last_key_value().map(|(&si, _)| si + 1))
            .unwrap_or(bb.stmts.len());
        let mut written_after_cache: BTreeMap<(usize, LocalId), bool> = BTreeMap::new();
        let mut check_written_after = |si: usize, l: LocalId| -> bool {
            *written_after_cache.entry((si, l)).or_insert_with(|| {
                if indirectly_mutated.contains(&l) {
                    return true;
                }
                let in_stmts = bb.stmts.iter().take(pack_end).skip(si).any(|s| {
                    let mut defs = BTreeSet::new();
                    record_stmt_defs(s, &mut defs);
                    defs.contains(&l)
                });
                if in_stmts {
                    return true;
                }
                let mut tdefs = BTreeSet::new();
                record_term_defs(&bb.terminator, &mut tdefs);
                tdefs.contains(&l)
            })
        };

        for (si, stmt) in bb.stmts.iter().enumerate() {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, stmt.span());
            // Save pre-write operands before executing `stmt`.
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, ty, sexpr) in &need.slots {
                    let val_op = match sexpr {
                        SavedExpr::Lhs(op) | SavedExpr::Rhs(op) | SavedExpr::Unary(op) => copy_saved_operand(op, &map_local),
                        SavedExpr::IndexLocal(il) => Operand::copy_local(map_local(*il)),
                        SavedExpr::Result(_) => continue,
                    };
                    if b_tape.is_some() {
                        let orig_plain = match sexpr {
                            SavedExpr::Lhs(Operand::Copy(p) | Operand::Move(p))
                            | SavedExpr::Rhs(Operand::Copy(p) | Operand::Move(p))
                            | SavedExpr::Unary(Operand::Copy(p) | Operand::Move(p))
                                if p.is_plain_local() =>
                            {
                                Some(p.local)
                            }
                            SavedExpr::IndexLocal(il) => Some(*il),
                            _ => None,
                        };
                        if let Some(ol) = orig_plain {
                            if !check_written_after(si, ol) {
                                frame_ops.insert(*slot_id, val_op);
                                continue;
                            }
                        }
                        let tmp = ctx.assign_new("__ad_svt", ty.clone(), Rvalue::Use(val_op));
                        frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                    } else if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                    }
                }
            }
            // Snapshot borrow index / subslice bounds at `si` before statement execution.
            if let Some(caps) = shadow_captures.get(&(bb.id, si)) {
                for (cap_l, val_op) in caps {
                    ctx.assign(Place::local(*cap_l), Rvalue::Use(val_op.clone()));
                }
            }
            // Execute original primal statement.
            match stmt {
                Statement::Drop { .. } => {}
                other => ctx.push(remap_stmt_basic(module, work, other, &map_local)),
            }
            // Emit parallel borrow/subslice shadow binding right after the primal binding.
            if let Some((aid, rv)) = shadow_by_pos.get(&(bb.id, si)) {
                ctx.assign(Place::local(*aid), rv.clone());
            }
            // Save post-write result operands (`exp`, `div`, `sqrt`, `tan`, `pow`).
            if let Some(need) = b_needs.and_then(|m| m.get(&si)) {
                for (slot_id, ty, sexpr) in &need.slots {
                    if let SavedExpr::Result(p) = sexpr {
                        let val_op = Operand::Copy(map_place(p, &map_local));
                        if b_tape.is_some() {
                            if p.is_plain_local() && !check_written_after(si + 1, p.local) {
                                frame_ops.insert(*slot_id, val_op);
                            } else {
                                let tmp = ctx.assign_new("__ad_svr", ty.clone(), Rvalue::Use(val_op));
                                frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                            }
                        } else if let Some(&lid) = scalar_saved.get(slot_id) {
                            ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                        }
                    }
                }
            }
            if let Some(plan) = indexed.filter(|_| si + 1 == pack_end) {
                let tape = b_tape.expect("counted loop has a frame");
                let dst = Place::local(tape.0).index(map_local(plan.induction));
                ctx.assign(dst, pack_frame(tape, &frame_ops));
            }
            cur_bb = ctx.cur_bb;
        }

        // Handle terminator (including intrinsic call input save and pred recording).
        if bb.id == exit_bb {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, span);
            if let Some(&ret_adj) = adj_local.get(&ret_local) {
                let seed_op = match seed_param {
                    Some(sp) => Operand::copy_local(sp),
                    None => Operand::Const(scalar_one(&work.ret_ty).unwrap_or(ConstValue::F64(1.0))),
                };
                ctx.assign(Place::local(ret_adj), Rvalue::Use(seed_op));
            }
            let end = ctx.cur_bb;
            ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_blocks[bb.id.index()]));
            continue;
        }

        let make_edge = |out: &mut Function, succ: BlockId, from: BlockId, s: Span| -> BlockId {
            if !multi_pred_blocks.contains(&succ) {
                return fwd_blocks[succ.index()];
            }
            let tramp = out.add_block();
            if let Some(pt) = pred_tape {
                out.blocks[tramp.index()].push(Statement::ColumnsPush {
                    columns: Place::local(pt),
                    value: Operand::Const(ConstValue::U32(from.0)),
                    span: s,
                });
            } else if let Some(&pl) = pred_local.get(&succ) {
                out.blocks[tramp.index()].push(Statement::Assign {
                    place: Place::local(pl),
                    rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(from.0))),
                    span: s,
                });
            }
            out.blocks[tramp.index()].set_term(Terminator::Goto(fwd_blocks[succ.index()]));
            tramp
        };

        // Save intrinsic call arg before pushing frame.
        let term_si = bb.stmts.len();
        if let Some(need) = b_needs.and_then(|m| m.get(&term_si)) {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            for (slot_id, ty, sexpr) in &need.slots {
                if let SavedExpr::Unary(op) = sexpr {
                    let val_op = copy_saved_operand(op, &map_local);
                    if b_tape.is_some() {
                        let tmp = ctx.assign_new("__ad_svi", ty.clone(), Rvalue::Use(val_op));
                        frame_ops.insert(*slot_id, Operand::copy_local(tmp));
                    } else if let Some(&lid) = scalar_saved.get(slot_id) {
                        ctx.assign(Place::local(lid), Rvalue::Use(val_op));
                    }
                }
            }
            cur_bb = ctx.cur_bb;
        }

        // Growable tapes can also have captures at the terminator.
        if let Some(tape) = b_tape.filter(|_| indexed.is_none()) {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            let frame = pack_frame(tape, &frame_ops);
            let frame_v = ctx.assign_new("__ad_frv", Type::Struct(tape.1), frame);
            ctx.push(Statement::ColumnsPush {
                columns: Place::local(tape.0),
                value: Operand::copy_local(frame_v),
                span: bb.terminator.span(),
            });
            cur_bb = ctx.cur_bb;
        }

        match &bb.terminator {
            Terminator::Goto(t) => {
                if multi_pred_blocks.contains(t) {
                    if let Some(pt) = pred_tape {
                        out.blocks[cur_bb.index()].push(Statement::ColumnsPush {
                            columns: Place::local(pt),
                            value: Operand::Const(ConstValue::U32(bb.id.0)),
                            span,
                        });
                    } else if let Some(&pl) = pred_local.get(t) {
                        out.blocks[cur_bb.index()].push(Statement::Assign {
                            place: Place::local(pl),
                            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(bb.id.0))),
                            span,
                        });
                    }
                }
                out.blocks[cur_bb.index()].set_term(Terminator::Goto(fwd_blocks[t.index()]));
            }
            Terminator::Branch { cond, then_block, else_block, span: bspan } => {
                let td = make_edge(&mut out, *then_block, bb.id, *bspan);
                let ed = make_edge(&mut out, *else_block, bb.id, *bspan);
                out.blocks[cur_bb.index()].set_term(Terminator::Branch {
                    cond: map_operand(cond, &map_local),
                    then_block: td,
                    else_block: ed,
                    span: *bspan,
                });
            }
            Terminator::SwitchInt { discr, targets, otherwise, span: sspan } => {
                let mapped_targets: Vec<(u64, BlockId)> = targets
                    .iter()
                    .map(|(v, b)| (*v, make_edge(&mut out, *b, bb.id, *sspan)))
                    .collect();
                let oth = make_edge(&mut out, *otherwise, bb.id, *sspan);
                out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                    discr: map_operand(discr, &map_local),
                    targets: mapped_targets,
                    otherwise: oth,
                    span: *sspan,
                });
            }
            Terminator::Call { callee, args, dst, next, span: cspan } => {
                let target = make_edge(&mut out, *next, bb.id, *cspan);
                out.blocks[cur_bb.index()].set_term(Terminator::Call {
                    callee: map_operand(callee, &map_local),
                    args: args.iter().map(|a| map_operand(a, &map_local)).collect(),
                    dst: dst.as_ref().map(|p| map_place(p, &map_local)),
                    next: target,
                    span: *cspan,
                });
            }
            Terminator::Trap { code, span: tspan } => {
                out.blocks[cur_bb.index()].set_term(Terminator::Trap { code: *code, span: *tspan });
            }
            Terminator::Unreachable { span: uspan } => {
                out.blocks[cur_bb.index()].set_term(Terminator::Unreachable { span: *uspan });
            }
            Terminator::Return { .. } => {}
        }
    }

    // Emit reverse pass blocks.
    for bb in &work.blocks {
        if !cfg.reachable[bb.id.index()] {
            continue;
        }
        let mut cur_bb = rev_blocks[bb.id.index()];
        let b_needs = needs.get(&bb.id);
        let mut frame_local: Option<(LocalId, &BTreeMap<usize, u32>)> = None;

        if let Some(&(tape_l, sid, ref slot_to_field, _)) = block_tape.get(&bb.id) {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            let fl = ctx.func.add_local("__ad_pop", Type::Struct(sid), true, bb.terminator.span());
            if let Some(plan) = counted.filter(|c| c.body == bb.id) {
                plan.pop(&mut ctx, tape_l, fl);
            } else {
                ctx.push(Statement::ColumnsPop {
                    columns: Place::local(tape_l),
                    dst: Some(Place::local(fl)),
                    span: bb.terminator.span(),
                });
            }
            frame_local = Some((fl, slot_to_field));
            cur_bb = ctx.cur_bb;
        }

        let load_saved = |slot_id: usize| -> Option<Operand> {
            if let Some((fl, s2f)) = frame_local {
                let fidx = *s2f.get(&slot_id)?;
                Some(Operand::Copy(Place::local(fl).field(fidx)))
            } else {
                scalar_saved.get(&slot_id).copied().map(Operand::copy_local)
            }
        };

        // Reverse intrinsic call terminator (if any), emitting terminator-scoped shadows first.
        if let Some(shadows) = rev_term_shadows.get(&bb.id) {
            let tspan = bb.terminator.span();
            for (aid, rv) in shadows {
                out.blocks[cur_bb.index()].push(Statement::Assign {
                    place: Place::local(*aid),
                    rvalue: rv.clone(),
                    span: tspan,
                });
            }
        }
        {
            let mut ctx = EmitCtx::new(&mut out, cur_bb, bb.terminator.span());
            emit_rev_intrinsic_call(
                module,
                work,
                bb,
                b_needs,
                &load_saved,
                active_locals,
                &adj_local,
                term_borrow_env.get(&bb.id),
                &map_local,
                tmap,
                &mut ctx,
            );
            cur_bb = ctx.cur_bb;
        }

        // Reverse statements from last to first.
        let cur_block_locals = rev_info.block_local_adjs.get(&bb.id).unwrap_or(&empty_block_locals);
        let mut rstate = RevBlockState {
            info: &rev_info,
            bb_stmts: &bb.stmts,
            cur_si: 0,
            cur_block_locals,
            zero_adjs: cur_block_locals.clone(),
            aliases: BTreeMap::new(),
        };
        for (si, stmt) in bb.stmts.iter().enumerate().rev() {
            rstate.cur_si = si;
            if let Some(shadows) = rev_stmt_shadows.get(&(bb.id, si)) {
                for (aid, rv) in shadows {
                    out.blocks[cur_bb.index()].push(Statement::Assign {
                        place: Place::local(*aid),
                        rvalue: rv.clone(),
                        span,
                    });
                }
            }
            let mut ctx = EmitCtx::new(&mut out, cur_bb, stmt.span());
            if let Some(flush) = imm_flushes.get(&(bb.id, si)) {
                emit_accum_into(
                    module,
                    ctx.func,
                    ctx.cur_bb,
                    flush.dst.clone(),
                    &flush.ty,
                    Operand::copy_local(flush.aid),
                    false,
                    stmt.span(),
                );
                let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &flush.ty, stmt.span());
                ctx.assign(Place::local(flush.aid), Rvalue::Use(z));
            } else {
                let saved = SavedBundle::from_need(b_needs.and_then(|m| m.get(&si)), &load_saved);
                emit_reverse_stmt(
                    module,
                    work,
                    stmt,
                    active_locals,
                    &adj_local,
                    stmt_borrow_env.get(&(bb.id, si)),
                    &map_local,
                    &saved,
                    tmap,
                    &mut rstate,
                    &mut ctx,
                );
            }
            cur_bb = ctx.cur_bb;
        }

        // Dispatch back to predecessor block (or epilogue at entry).
        let rpreds: Vec<BlockId> = cfg.preds[bb.id.index()]
            .iter()
            .copied()
            .filter(|p| cfg.reachable[p.index()])
            .collect();
        if let Some(plan) = counted.filter(|c| c.header == bb.id) {
            // The only incoming edges are entry and the unconditional latch.
            // Each unconsumed frame corresponds to exactly one latch edge.
            out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                discr: Operand::copy_local(plan.cursor),
                targets: vec![(0, rev_blocks[work.entry_block.index()])],
                otherwise: rev_blocks[plan.body.index()],
                span,
            });
        } else if bb.id == work.entry_block && !entry_has_loop_back {
            out.blocks[cur_bb.index()].set_term(Terminator::Goto(epilogue_bb));
        } else if bb.id == work.entry_block {
            let prev_id = out.add_local("__ad_pp_e", Type::U32, true, span);
            if let Some(pt) = pred_tape {
                out.blocks[cur_bb.index()].push(Statement::ColumnsPop {
                    columns: Place::local(pt),
                    dst: Some(Place::local(prev_id)),
                    span,
                });
            }
            let mut targets: Vec<(u64, BlockId)> = rpreds
                .iter()
                .map(|p| (p.0 as u64, rev_blocks[p.index()]))
                .collect();
            targets.sort_by_key(|(v, _)| *v);
            out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                discr: Operand::copy_local(prev_id),
                targets,
                otherwise: epilogue_bb,
                span,
            });
        } else {
            match rpreds.len() {
                0 => out.blocks[cur_bb.index()].set_term(Terminator::Goto(epilogue_bb)),
                1 => out.blocks[cur_bb.index()].set_term(Terminator::Goto(rev_blocks[rpreds[0].index()])),
                _ => {
                    let prev_id = if let Some(pt) = pred_tape {
                        let pl = out.add_local("__ad_pp", Type::U32, true, span);
                        out.blocks[cur_bb.index()].push(Statement::ColumnsPop {
                            columns: Place::local(pt),
                            dst: Some(Place::local(pl)),
                            span,
                        });
                        pl
                    } else {
                        pred_local[&bb.id]
                    };
                    let mut targets: Vec<(u64, BlockId)> = rpreds[..rpreds.len() - 1]
                        .iter()
                        .map(|p| (p.0 as u64, rev_blocks[p.index()]))
                        .collect();
                    let otherwise = rev_blocks[rpreds[rpreds.len() - 1].index()];
                    targets.sort_by_key(|(v, _)| *v);
                    out.blocks[cur_bb.index()].set_term(Terminator::SwitchInt {
                        discr: Operand::copy_local(prev_id),
                        targets,
                        otherwise,
                        span,
                    });
                }
            }
        }
    }

    // Epilogue: drop all Columns tapes and return `(ret_val, grads)`.
    let mut ctx = EmitCtx::new(&mut out, epilogue_bb, span);
    let tape_is_stack_only = tapes_to_drop.is_empty();
    for tape_l in tapes_to_drop {
        ctx.push(Statement::Drop { place: Place::local(tape_l), span });
    }
    let ret_val = emit_pack_return(module, work, plan, ret_local, &adj_local, &map_local, &grad_tys, &mut ctx);
    let end = ctx.cur_bb;
    ctx.func.blocks[end.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ret_val),
        span,
    });

    if !has_loops && options.memory_budget == super::MemoryBudget::Unlimited {
        if let Some(compact) = super::scalar::compact(module, &out) {
            // Compaction emits only SSA computations and the result tuple.
            // The saved primal values still feed their adjoints, but they
            // no longer have separate snapshot slots. Keep stored_values
            // as the logical count and charge only dedicated tape storage.
            out = compact;
            tape_bytes_est = 0;
        }
    }
    let func_id = module.add_function(out);
    Ok(AutodiffReport {
        func_id,
        func_name: gen_name.to_owned(),
        primal_func_id: orig.id,
        ret_diff_ty: tmap.value_tangent_type(module, &work.ret_ty),
        stats: AutodiffStats {
            mode: options.mode,
            memory_budget: options.memory_budget,
            estimated_tape_bytes: tape_bytes_est,
            checkpoint_slots: 0,
            window_iters: 0,
            checkpointed_loops: 0,
            taped_loops: cfg.loops.len(),
            recomputed_locals: 0,
            stored_values,
            active_params: plan.active_params.clone(),
            tape_is_stack_only,
        },
    })
}

fn pack_frame(tape: &BlockTape, values: &BTreeMap<usize, Operand>) -> Rvalue {
    let (_, sid, slot_to_field, field_tys) = tape;
    let mut operands = vec![Operand::Const(ConstValue::Unit); field_tys.len()];
    for (&slot, &field) in slot_to_field {
        if let Some(op) = values.get(&slot) {
            operands[field as usize] = op.clone();
        }
    }
    Rvalue::Aggregate { kind: AggregateKind::Struct(*sid), operands }
}
