//! Bounded-memory reverse-mode emission using fixed-size stack checkpoint and window arrays.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Terminator, UnOp};
use crate::types::{BlockId, LocalId, Type};

use super::super::budget::{plan_loop_budget, tape_bytes};
use super::super::cfg::{loop_entry_live_locals, CfgInfo};
use super::super::derivatives::EmitCtx;
use super::super::effects::DiffPlan;
use super::super::types::{emit_zero_value, scalar_one, TangentMap};
use super::super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, MemoryBudget};
use super::analysis::{analyze_rev_block_info, collect_saved_needs};
use super::emit::{
    can_reach, dispatch_acyclic_preds, emit_acyclic_block_stmts, emit_acyclic_fwd_block,
    emit_loop_body_forward, emit_pack_return, emit_rev_block_body, emit_reverse_iter_frame,
    emit_zero_struct, topo_sort_subset,
};
use super::{add_frame_struct, build_return_type, setup_reverse_params_and_adjoints, RevSetup};

/// Emits bounded-memory reverse-mode AD using fixed-size stack checkpoint + window arrays
/// with online stride-doubling checkpoint compaction (exact, zero heap allocation).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_checkpointed_reverse(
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
    let lp = &cfg.loops[0];
    // Order `lp.body` blocks topologically ignoring back-edge to `lp.header`.
    let topo_body = topo_sort_subset(work, &lp.body, lp.header);
    // `post_blocks`: reachable from `lp.body` (outside `lp.body`).
    // `pre_blocks`: reachable from entry, outside `lp.body` and `post_blocks` (incl. bypass branches).
    let mut post_blocks: BTreeSet<BlockId> = BTreeSet::new();
    {
        let mut stack: Vec<BlockId> = lp
            .body
            .iter()
            .flat_map(|b| work.blocks[b.index()].terminator.successors())
            .filter(|s| s.index() < work.blocks.len() && cfg.reachable[s.index()] && !lp.body.contains(s))
            .collect();
        while let Some(b) = stack.pop() {
            if !post_blocks.insert(b) {
                continue;
            }
            for s in work.blocks[b.index()].terminator.successors() {
                if s.index() < work.blocks.len() && cfg.reachable[s.index()] && !lp.body.contains(&s) && !post_blocks.contains(&s) {
                    stack.push(s);
                }
            }
        }
    }
    if post_blocks.iter().any(|&b| can_reach(work, b, lp.header, &lp.body)) {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "post-loop path re-enters loop header; bounded checkpointing requires a single acyclic loop region",
            &orig.name,
            orig.span,
        ));
    }
    let pre_blocks: BTreeSet<BlockId> = (0..work.blocks.len())
        .map(|i| BlockId(i as u32))
        .filter(|b| cfg.reachable[b.index()] && !lp.body.contains(b) && !post_blocks.contains(b))
        .collect();
    if !post_blocks.contains(&exit_bb) {
        return Err(AutodiffError::new(
            "E_AD_BUDGET_EXCEEDED",
            "exit block is not dominated by loop exit; bounded checkpointing requires a post-loop exit",
            &orig.name,
            orig.span,
        ));
    }

    let needs = collect_saved_needs(module, work, cfg, active_locals, true);
    let live_state = loop_entry_live_locals(work, lp);

    // Build checkpoint state struct `{ iter: u32, s0, s1, ... }`.
    let mut cp_field_tys = vec![Type::U32];
    for &l in &live_state {
        cp_field_tys.push(work.locals[l.index()].ty.clone());
    }
    let cp_sid = add_frame_struct(module, format!("__ad_cp_{}_{}", orig.id.0, module.structs.len()), &cp_field_tys, span);

    // Build per-iteration frame struct `{ took_b: bool..., saved_slots... }`.
    let mut iter_field_tys = Vec::new();
    let mut took_field: BTreeMap<BlockId, u32> = BTreeMap::new();
    let mut slot_field: BTreeMap<usize, u32> = BTreeMap::new();
    let mut stored_values = 0usize;
    for &b in &topo_body {
        took_field.insert(b, iter_field_tys.len() as u32);
        iter_field_tys.push(Type::Bool);
        if let Some(bm) = needs.get(&b) {
            for need in bm.values() {
                for (slot_id, ty, _) in &need.slots {
                    slot_field.insert(*slot_id, iter_field_tys.len() as u32);
                    iter_field_tys.push(ty.clone());
                    stored_values += 1;
                }
            }
        }
    }
    let iter_sid = add_frame_struct(module, format!("__ad_if_{}_{}", orig.id.0, module.structs.len()), &iter_field_tys, span);

    let (combined_ret, grad_tys) = build_return_type(module, work, plan, tmap);
    let mut out = Function::new(gen_name.to_owned(), combined_ret, span);
    out.is_pub = orig.is_pub;
    out.is_fast_math = orig.is_fast_math;

    let RevSetup { seed_param, adj_local, col_view_adjs: _col_adjs, local_offset, adj_to_zero } =
        setup_reverse_params_and_adjoints(module, work, options, plan, tmap, &mut out, active_locals);
    let map_local = |l: LocalId| -> LocalId {
        if l.index() < work.param_count { l } else { LocalId(l.0 + local_offset) }
    };

    // Scalar saved locals for pre/post acyclic blocks.
    let mut scalar_saved: BTreeMap<usize, LocalId> = BTreeMap::new();
    for (&bid, bm) in &needs {
        if lp.body.contains(&bid) {
            continue;
        }
        for need in bm.values() {
            for (slot_id, ty, _) in &need.slots {
                scalar_saved.insert(*slot_id, out.add_local(format!("__ad_sv_{slot_id}"), ty.clone(), true, span));
                stored_values += 1;
            }
        }
    }

    // Predecessor locals for acyclic pre/post blocks.
    let mut pred_local: BTreeMap<BlockId, LocalId> = BTreeMap::new();
    for b in pre_blocks.iter().chain(post_blocks.iter()) {
        if *b == work.entry_block {
            continue;
        }
        let rcnt = cfg.preds[b.index()]
            .iter()
            .filter(|p| cfg.reachable[p.index()] && (pre_blocks.contains(p) || post_blocks.contains(p) || lp.body.contains(p)))
            .count();
        if rcnt >= 2 {
            pred_local.insert(*b, out.add_local(format!("__ad_pr_{}", b.0), Type::U32, true, span));
        }
    }

    // Dedicated return snapshot so checkpoint replay can never clobber `ret_local`!
    let saved_ret = out.add_local("__ad_ret_sv", work.ret_ty.clone(), true, span);
    let retained = scalar_saved.values().chain(pred_local.values()).chain([&saved_ret]);
    let fixed = tape_bytes(module, orig, retained.map(|id| &out.locals[id.index()].ty))?;
    let remaining = options.memory_budget.reserve(fixed, &orig.name, span)?;
    let iter_fr_ty = Type::Struct(iter_sid);
    let cp_ty = Type::Struct(cp_sid);
    let cp = plan_loop_budget(
        remaining,
        tape_bytes(module, orig, [&iter_fr_ty])?,
        tape_bytes(module, orig, [&cp_ty])?,
        true,
        &orig.name,
        span,
    )?;
    let checkpoint_slots = cp.checkpoint_slots;
    let window_iters = cp.window_iters;
    let cp_arr_ty = Type::Array(Box::new(cp_ty), checkpoint_slots as u32);
    let win_arr_ty = Type::Array(Box::new(iter_fr_ty.clone()), window_iters as u32);
    let buffers = tape_bytes(module, orig, [&cp_arr_ty, &win_arr_ty, &iter_fr_ty, &iter_fr_ty])?;
    let actual_peak_bytes = fixed.checked_add(buffers).ok_or_else(|| {
        AutodiffError::new("E_AD_BUDGET_EXCEEDED", "checkpoint and tape size overflows usize", &orig.name, span)
    })?;
    if let MemoryBudget::Bytes(limit) = options.memory_budget {
        if actual_peak_bytes > limit {
            return Err(AutodiffError::new(
                "E_AD_BUDGET_EXCEEDED",
                format!("actual ABI checkpoint + window + fixed tape ({actual_peak_bytes} B) exceed budget {limit} B"),
                &orig.name,
                orig.span,
            ));
        }
    }
    let cp_buf = out.add_local("__ad_cp_buf", cp_arr_ty.clone(), true, span);
    let win_buf = out.add_local("__ad_win_buf", win_arr_ty.clone(), true, span);
    let cp_len = out.add_local("__ad_cp_len", Type::U32, true, span);
    let cp_stride = out.add_local("__ad_cp_stride", Type::U32, true, span);
    let cur_iter = out.add_local("__ad_iter", Type::U32, true, span);
    let total_iters = out.add_local("__ad_total", Type::U32, true, span);
    let win_start = out.add_local("__ad_wstart", Type::U32, true, span);
    let win_end = out.add_local("__ad_wend", Type::U32, true, span);
    let exit_frame = out.add_local("__ad_exit_fr", Type::Struct(iter_sid), true, span);
    let iter_frame = out.add_local("__ad_cur_fr", Type::Struct(iter_sid), true, span);
    let rev_iter = out.add_local("__ad_riter", Type::U32, true, span);
    let replay_iter = out.add_local("__ad_rep_i", Type::U32, true, span);
    let seg_start = out.add_local("__ad_seg_s", Type::U32, true, span);

    // Initialize checkpoints, window, scalars, and adjoints in entry block.
    let init_bb = out.add_block();
    out.entry_block = init_bb;
    {
        let mut ctx = EmitCtx::new(&mut out, init_bb, span);
        let z_cp = emit_zero_struct(module, ctx.func, ctx.cur_bb, cp_sid, span);
        let cp_init: Vec<Operand> = (0..checkpoint_slots).map(|_| z_cp.clone()).collect();
        ctx.assign(Place::local(cp_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(cp_sid)), operands: cp_init });
        let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
        let win_init: Vec<Operand> = (0..window_iters).map(|_| z_fr.clone()).collect();
        ctx.assign(Place::local(win_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(iter_sid)), operands: win_init });
        ctx.assign(Place::local(exit_frame), Rvalue::Use(z_fr.clone()));
        ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
        ctx.assign(Place::local(cp_len), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(cp_stride), Rvalue::Use(Operand::Const(ConstValue::U32(1))));
        ctx.assign(Place::local(cur_iter), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(total_iters), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(win_start), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(win_end), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        let z_ret = emit_zero_value(module, ctx.func, ctx.cur_bb, &work.ret_ty, span);
        ctx.assign(Place::local(saved_ret), Rvalue::Use(z_ret));
        for &lid in scalar_saved.values() {
            let ty = ctx.func.locals[lid.index()].ty.clone();
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &ty, span);
            ctx.assign(Place::local(lid), Rvalue::Use(z));
        }
        for &aid in &adj_to_zero {
            let dty = ctx.func.locals[aid.index()].ty.clone();
            let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &dty, span);
            ctx.assign(Place::local(aid), Rvalue::Use(z));
        }
        // Zero any original non-param locals in live_state so initial checkpoint snapshot never reads uninit.
        for &ll in &live_state {
            if ll.index() >= work.param_count {
                let lty = work.locals[ll.index()].ty.clone();
                let z = emit_zero_value(module, ctx.func, ctx.cur_bb, &lty, span);
                ctx.assign(Place::local(map_local(ll)), Rvalue::Use(z));
            }
        }
    }

    let fwd_pre: BTreeMap<BlockId, BlockId> = pre_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let fwd_post: BTreeMap<BlockId, BlockId> = post_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let rev_pre: BTreeMap<BlockId, BlockId> = pre_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let rev_post: BTreeMap<BlockId, BlockId> = post_blocks.iter().map(|&b| (b, out.add_block())).collect();
    let fwd_loop_hdr = out.add_block();
    let rev_exit_fr_bb = out.add_block();
    let rev_loop_hdr = out.add_block();
    let epilogue_bb = out.add_block();

    // Jump from init to entry block (which is either in `pre_blocks` or IS `lp.header`).
    let entry_dest = if work.entry_block == lp.header {
        fwd_loop_hdr
    } else {
        fwd_pre[&work.entry_block]
    };
    out.blocks[init_bb.index()].set_term(Terminator::Goto(entry_dest));

    // Emit pre-loop forward blocks (routing bypass edges directly to `fwd_post`).
    for &b in &pre_blocks {
        emit_acyclic_fwd_block(
            module, work, b, fwd_pre[&b], &needs, &scalar_saved, &pred_local,
            &map_local,
            &|t| {
                if t == lp.header {
                    fwd_loop_hdr
                } else if post_blocks.contains(&t) {
                    fwd_post[&t]
                } else {
                    fwd_pre[&t]
                }
            },
            &mut out,
        );
    }

    // Emit forward loop header with online checkpoint compaction.
    {
        let mut ctx = EmitCtx::new(&mut out, fwd_loop_hdr, span);
        // Save checkpoint if `cur_iter % cp_stride == 0` (always save iter=0 into cp_buf[0]).
        let rem = ctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::copy_local(cp_stride));
        let should_cp = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem), Operand::Const(ConstValue::U32(0)));
        let allow_more = if checkpoint_slots == 1 {
            ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(0)))
        } else {
            ctx.assign_new("__ad_am", Type::Bool, Rvalue::Use(Operand::Const(ConstValue::Bool(true))))
        };
        let do_cp = ctx.binop(BinOp::And, Type::Bool, Operand::copy_local(should_cp), Operand::copy_local(allow_more));
        ctx.branch_if(
            Operand::copy_local(do_cp),
            |c| {
                if checkpoint_slots > 1 {
                    let is_full = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(checkpoint_slots as u32)));
                    c.branch_if(
                        Operand::copy_local(is_full),
                        |c2| {
                            // Keep slot 0 pinned at iter 0; compact slots 2, 4, ... -> 1, 2, ...
                            let j = c2.assign_new("__ad_cj", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
                            let chdr = c2.func.add_block();
                            let cbody = c2.func.add_block();
                            let cend = c2.func.add_block();
                            let prev = c2.cur_bb;
                            c2.func.blocks[prev.index()].set_term(Terminator::Goto(chdr));
                            let mut hc = EmitCtx::new(c2.func, chdr, span);
                            let src_i = hc.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(2)));
                            let cont = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(src_i), Operand::Const(ConstValue::U32(checkpoint_slots as u32)));
                            let hcur = hc.cur_bb;
                            hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(cont), then_block: cbody, else_block: cend, span });
                            let mut bc = EmitCtx::new(c2.func, cbody, span);
                            let val = Operand::Copy(Place::local(cp_buf).index(src_i));
                            bc.assign(Place::local(cp_buf).index(j), Rvalue::Use(val));
                            let jnext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(1)));
                            bc.assign(Place::local(j), Rvalue::Use(Operand::copy_local(jnext)));
                            let bcur = bc.cur_bb;
                            bc.func.blocks[bcur.index()].set_term(Terminator::Goto(chdr));
                            c2.cur_bb = cend;
                            c2.assign(Place::local(cp_len), Rvalue::Use(Operand::copy_local(j)));
                            let st2 = c2.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(cp_stride), Operand::Const(ConstValue::U32(2)));
                            c2.assign(Place::local(cp_stride), Rvalue::Use(Operand::copy_local(st2)));
                        },
                        |_| {},
                    );
                }
                // Re-check stride alignment after doubling so odd `checkpoint_slots` keep uniform 2^k spacing.
                let rem2 = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::copy_local(cp_stride));
                let still_aligned = c.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem2), Operand::Const(ConstValue::U32(0)));
                c.branch_if(
                    Operand::copy_local(still_aligned),
                    |wc| {
                        let mut ops = vec![Operand::copy_local(cur_iter)];
                        for &ll in &live_state {
                            ops.push(Operand::copy_local(map_local(ll)));
                        }
                        let snap = wc.assign_new("__ad_snap", Type::Struct(cp_sid), Rvalue::Aggregate { kind: AggregateKind::Struct(cp_sid), operands: ops });
                        wc.assign(Place::local(cp_buf).index(cp_len), Rvalue::Use(Operand::copy_local(snap)));
                        let nl = wc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(cp_len), Operand::Const(ConstValue::U32(1)));
                        wc.assign(Place::local(cp_len), Rvalue::Use(Operand::copy_local(nl)));
                    },
                    |_| {},
                );
            },
            |_| {},
        );
        // Zero `iter_frame` bools before running one body iteration.
        let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
        ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));

        let next_win_start = ctx.cur_bb;
        let body_bbs: BTreeMap<BlockId, BlockId> = topo_body.iter().map(|&b| (b, ctx.func.add_block())).collect();
        ctx.func.blocks[next_win_start.index()].set_term(Terminator::Goto(body_bbs[&lp.header]));

        // Emit forward iteration body (records into `iter_frame`; on latch writes `win_buf[iter % W]`; on exit writes `exit_frame`).
        emit_loop_body_forward(
            module, work, lp, &topo_body, &body_bbs, &needs, &took_field, &slot_field, iter_frame,
            &map_local,
            &mut |c, _from| {
                let slot = c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                c.assign(Place::local(win_buf).index(slot), Rvalue::Use(Operand::copy_local(iter_frame)));
                let ni = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(1)));
                c.assign(Place::local(cur_iter), Rvalue::Use(Operand::copy_local(ni)));
                // Update rolling window range `[win_start, win_end)`.
                c.assign(Place::local(win_end), Rvalue::Use(Operand::copy_local(cur_iter)));
                let gt_w = c.binop(BinOp::Gt, Type::Bool, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                let ws = c.select_val(
                    Operand::copy_local(gt_w),
                    Type::U32,
                    |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)))),
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                c.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(ws)));
                fwd_loop_hdr
            },
            &|c, target, from| {
                c.assign(Place::local(exit_frame), Rvalue::Use(Operand::copy_local(iter_frame)));
                c.assign(Place::local(total_iters), Rvalue::Use(Operand::copy_local(cur_iter)));
                if let Some(&pl) = pred_local.get(&target) {
                    c.assign(Place::local(pl), Rvalue::Use(Operand::Const(ConstValue::U32(from.0))));
                }
                fwd_post[&target]
            },
            ctx.func,
        );
    }

    // Emit post-loop forward blocks.
    for &b in &post_blocks {
        if b == exit_bb {
            let mut ctx = EmitCtx::new(&mut out, fwd_post[&b], span);
            let b_needs = needs.get(&b);
            emit_acyclic_block_stmts(module, work, b, b_needs, &scalar_saved, &map_local, &mut ctx);
            ctx.assign(Place::local(saved_ret), Rvalue::Use(Operand::copy_local(map_local(ret_local))));
            if let Some(&ret_adj) = adj_local.get(&ret_local) {
                let seed_op = match seed_param {
                    Some(sp) => Operand::copy_local(sp),
                    None => Operand::Const(scalar_one(&work.ret_ty).unwrap_or(ConstValue::F64(1.0))),
                };
                ctx.assign(Place::local(ret_adj), Rvalue::Use(seed_op));
            }
            let end = ctx.cur_bb;
            ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_post[&b]));
        } else {
            emit_acyclic_fwd_block(
                module, work, b, fwd_post[&b], &needs, &scalar_saved, &pred_local,
                &map_local, &|t| fwd_post[&t], &mut out,
            );
        }
    }

    let rev_info = analyze_rev_block_info(work, cfg, ret_local, active_locals, &adj_local);

    // Reverse post-loop blocks back to `rev_exit_fr_bb` (or bypass predecessor in `pre_blocks`).
    let mut rev_post_targets: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    for (&b, &rb) in &rev_post {
        rev_post_targets.insert(b, rb);
    }
    for (&b, &rb) in &rev_pre {
        rev_post_targets.insert(b, rb);
    }
    for &b in &lp.body {
        rev_post_targets.insert(b, rev_exit_fr_bb);
    }
    for &b in &post_blocks {
        let mut ctx = EmitCtx::new(&mut out, rev_post[&b], span);
        emit_rev_block_body(module, work, b, &needs, &|sid| scalar_saved.get(&sid).copied().map(Operand::copy_local), active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        let rpreds: Vec<BlockId> = cfg.preds[b.index()]
            .iter()
            .copied()
            .filter(|p| cfg.reachable[p.index()])
            .collect();
        let all_from_loop = !rpreds.is_empty() && rpreds.iter().all(|p| lp.body.contains(p));
        let next_bb = if all_from_loop {
            rev_exit_fr_bb
        } else {
            dispatch_acyclic_preds(&mut ctx, b, &rpreds, &pred_local, &rev_post_targets, epilogue_bb, span)
        };
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
    }

    // Reverse the partial final header/exit iteration from `exit_frame`.
    {
        let mut ctx = EmitCtx::new(&mut out, rev_exit_fr_bb, span);
        emit_reverse_iter_frame(module, work, &topo_body, &needs, &took_field, &slot_field, exit_frame, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        ctx.assign(Place::local(rev_iter), Rvalue::Use(Operand::copy_local(total_iters)));
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(rev_loop_hdr));
    }

    // Reverse loop `rev_iter = total_iters - 1 ..= 0` with replay-from-checkpoint on window miss!
    {
        let mut ctx = EmitCtx::new(&mut out, rev_loop_hdr, span);
        let done = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(0)));
        let pre_entry_rev = if work.entry_block == lp.header {
            epilogue_bb
        } else {
            let entry_preds: Vec<BlockId> = cfg.preds[lp.header.index()]
                .iter()
                .copied()
                .filter(|p| pre_blocks.contains(p))
                .collect();
            dispatch_acyclic_preds(&mut ctx, lp.header, &entry_preds, &pred_local, &rev_pre, epilogue_bb, span)
        };
        let step_bb = ctx.func.add_block();
        let cur = ctx.cur_bb;
        ctx.func.blocks[cur.index()].set_term(Terminator::Branch {
            cond: Operand::copy_local(done),
            then_block: pre_entry_rev,
            else_block: step_bb,
            span,
        });

        let mut sctx = EmitCtx::new(&mut out, step_bb, span);
        let ri1 = sctx.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(1)));
        sctx.assign(Place::local(rev_iter), Rvalue::Use(Operand::copy_local(ri1)));

        let ge_ws = sctx.binop(BinOp::Ge, Type::Bool, Operand::copy_local(rev_iter), Operand::copy_local(win_start));
        let lt_we = sctx.binop(BinOp::Lt, Type::Bool, Operand::copy_local(rev_iter), Operand::copy_local(win_end));
        let in_win = sctx.binop(BinOp::And, Type::Bool, Operand::copy_local(ge_ws), Operand::copy_local(lt_we));
        let miss = sctx.unop(UnOp::Not, Type::Bool, Operand::copy_local(in_win));

        sctx.branch_if(
            Operand::copy_local(miss),
            |mc| {
                // Find highest checkpoint `k` with `cp_buf[k].iter <= rev_iter`.
                let best_k = mc.assign_new("__ad_bk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(0))));
                let scan_k = mc.assign_new("__ad_sk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
                let shdr = mc.func.add_block();
                let sbody = mc.func.add_block();
                let sdone = mc.func.add_block();
                let scur = mc.cur_bb;
                mc.func.blocks[scur.index()].set_term(Terminator::Goto(shdr));
                let mut hc = EmitCtx::new(mc.func, shdr, span);
                let slt = hc.binop(BinOp::Lt, Type::Bool, Operand::copy_local(scan_k), Operand::copy_local(cp_len));
                let hcur = hc.cur_bb;
                hc.func.blocks[hcur.index()].set_term(Terminator::Branch { cond: Operand::copy_local(slt), then_block: sbody, else_block: sdone, span });
                let mut bc = EmitCtx::new(mc.func, sbody, span);
                let cp_it = Operand::Copy(Place::local(cp_buf).index(scan_k).field(0));
                let le_ri = bc.binop(BinOp::Le, Type::Bool, cp_it, Operand::copy_local(rev_iter));
                bc.branch_if(Operand::copy_local(le_ri), |u| u.assign(Place::local(best_k), Rvalue::Use(Operand::copy_local(scan_k))), |_| {});
                let knext = bc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(scan_k), Operand::Const(ConstValue::U32(1)));
                bc.assign(Place::local(scan_k), Rvalue::Use(Operand::copy_local(knext)));
                let bcur = bc.cur_bb;
                bc.func.blocks[bcur.index()].set_term(Terminator::Goto(shdr));

                mc.cur_bb = sdone;
                // Restore state from `cp_buf[best_k]`.
                let snap = mc.assign_new("__ad_rs", Type::Struct(cp_sid), Rvalue::Use(Operand::Copy(Place::local(cp_buf).index(best_k))));
                mc.assign(Place::local(replay_iter), Rvalue::Use(Operand::Copy(Place::local(snap).field(0))));
                for (fi, &ll) in live_state.iter().enumerate() {
                    mc.assign(Place::local(map_local(ll)), Rvalue::Use(Operand::Copy(Place::local(snap).field((fi + 1) as u32))));
                }
                // `seg_start = max(replay_iter, (rev_iter + 1).saturating_sub(window_iters))`.
                let target_end = mc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(1)));
                let gt_w = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(window_iters as u32)));
                let cand = mc.select_val(
                    Operand::copy_local(gt_w),
                    Type::U32,
                    |c2| Operand::copy_local(c2.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(target_end), Operand::Const(ConstValue::U32(window_iters as u32)))),
                    |_| Operand::Const(ConstValue::U32(0)),
                );
                let use_cand = mc.binop(BinOp::Gt, Type::Bool, Operand::copy_local(cand), Operand::copy_local(replay_iter));
                let ss = mc.select_val(Operand::copy_local(use_cand), Type::U32, |_| Operand::copy_local(cand), |_| Operand::copy_local(replay_iter));
                mc.assign(Place::local(seg_start), Rvalue::Use(Operand::copy_local(ss)));

                // Replay forward `replay_iter ..= rev_iter`, caching `[seg_start, rev_iter]` into `win_buf`.
                let rhdr = mc.func.add_block();
                let rdone = mc.func.add_block();
                let rcur = mc.cur_bb;
                mc.func.blocks[rcur.index()].set_term(Terminator::Goto(rhdr));
                let mut rc = EmitCtx::new(mc.func, rhdr, span);
                let rle = rc.binop(BinOp::Le, Type::Bool, Operand::copy_local(replay_iter), Operand::copy_local(rev_iter));
                let rrun = rc.func.add_block();
                let rhc = rc.cur_bb;
                rc.func.blocks[rhc.index()].set_term(Terminator::Branch { cond: Operand::copy_local(rle), then_block: rrun, else_block: rdone, span });
                let mut rzc = EmitCtx::new(mc.func, rrun, span);
                let z_fr = emit_zero_struct(module, rzc.func, rzc.cur_bb, iter_sid, span);
                rzc.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
                let rbody_bbs: BTreeMap<BlockId, BlockId> = topo_body.iter().map(|&b| (b, rzc.func.add_block())).collect();
                let rze = rzc.cur_bb;
                rzc.func.blocks[rze.index()].set_term(Terminator::Goto(rbody_bbs[&lp.header]));
                emit_loop_body_forward(
                    module, work, lp, &topo_body, &rbody_bbs, &needs, &took_field, &slot_field, iter_frame,
                    &map_local,
                    &mut |c, _from| {
                        let in_seg = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(replay_iter), Operand::copy_local(seg_start));
                        c.branch_if(
                            Operand::copy_local(in_seg),
                            |wc| {
                                let slot = wc.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(replay_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
                                wc.assign(Place::local(win_buf).index(slot), Rvalue::Use(Operand::copy_local(iter_frame)));
                            },
                            |_| {},
                        );
                        let ri_n = c.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(replay_iter), Operand::Const(ConstValue::U32(1)));
                        c.assign(Place::local(replay_iter), Rvalue::Use(Operand::copy_local(ri_n)));
                        rhdr
                    },
                    &|_, _, _| rdone,
                    mc.func,
                );
                mc.cur_bb = rdone;
                mc.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(seg_start)));
                mc.assign(Place::local(win_end), Rvalue::Use(Operand::copy_local(target_end)));
            },
            |_| {},
        );

        let slot = sctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(window_iters as u32)));
        let loaded = sctx.assign_new("__ad_lf", Type::Struct(iter_sid), Rvalue::Use(Operand::Copy(Place::local(win_buf).index(slot))));
        emit_reverse_iter_frame(module, work, &topo_body, &needs, &took_field, &slot_field, loaded, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut sctx);
        let se = sctx.cur_bb;
        sctx.func.blocks[se.index()].set_term(Terminator::Goto(rev_loop_hdr));
    }

    // Reverse pre-loop blocks back to epilogue.
    for &b in &pre_blocks {
        let mut ctx = EmitCtx::new(&mut out, rev_pre[&b], span);
        emit_rev_block_body(module, work, b, &needs, &|sid| scalar_saved.get(&sid).copied().map(Operand::copy_local), active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        let next_bb = if b == work.entry_block {
            epilogue_bb
        } else {
            let rpreds: Vec<BlockId> = cfg.preds[b.index()]
                .iter()
                .copied()
                .filter(|p| pre_blocks.contains(p))
                .collect();
            dispatch_acyclic_preds(&mut ctx, b, &rpreds, &pred_local, &rev_pre, epilogue_bb, span)
        };
        let end = ctx.cur_bb;
        ctx.func.blocks[end.index()].set_term(Terminator::Goto(next_bb));
    }

    let mut ectx = EmitCtx::new(&mut out, epilogue_bb, span);
    let ret_val = emit_pack_return(module, work, plan, saved_ret, &adj_local, &|l| l, &grad_tys, &mut ectx);
    let end = ectx.cur_bb;
    ectx.func.blocks[end.index()].set_term(Terminator::Return {
        value: Operand::copy_local(ret_val),
        span,
    });

    let func_id = module.add_function(out);
    Ok(AutodiffReport {
        func_id,
        func_name: gen_name.to_owned(),
        primal_func_id: orig.id,
        ret_diff_ty: tmap.value_tangent_type(module, &work.ret_ty),
        stats: AutodiffStats {
            mode: options.mode,
            memory_budget: options.memory_budget,
            estimated_tape_bytes: actual_peak_bytes,
            checkpoint_slots,
            window_iters,
            checkpointed_loops: 1,
            taped_loops: 0,
            recomputed_locals: live_state.len(),
            stored_values,
            active_params: plan.active_params.clone(),
            tape_is_stack_only: true,
        },
    })
}
