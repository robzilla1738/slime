//! Bounded-memory reverse-mode emission using fixed-size stack checkpoint and window arrays.

mod scale;

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{AggregateKind, BinOp, ConstValue, Function, Module, Operand, Place, Rvalue, Statement, Terminator};
use crate::types::{BlockId, LocalId, Type};

use super::super::budget::{plan_loop_budget_with_trips, tape_bytes};
use super::super::cfg::{record_stmt_defs, record_term_defs, replay_live_locals, CfgInfo};
use super::super::derivatives::EmitCtx;
use super::super::effects::DiffPlan;
use super::super::types::{emit_zero_value, scalar_one, TangentMap};
use super::super::{AutodiffError, AutodiffOptions, AutodiffReport, AutodiffStats, MemoryBudget};
use super::analysis::{analyze_rev_block_info, collect_indirectly_mutated_locals, collect_saved_needs};
use super::emit::{
    can_reach, dispatch_acyclic_preds, emit_acyclic_block_stmts, emit_acyclic_fwd_block,
    emit_loop_body_forward, emit_pack_return, emit_rev_block_body, emit_reverse_iter_frame,
    emit_zero_struct, topo_sort_subset,
};
use super::{add_frame_struct, build_return_type, setup_reverse_params_and_adjoints, RevSetup};

// A complete counted window is indexed by the current trip, which is
// unchanged throughout the body. Retarget the coalesced save in place:
// the same operands are read at the same span before any later writes.
// Partial packs still need the previous contents of the temporary.
fn pack_window_row(out: &mut Function, body: BlockId, frame: LocalId, row: Place) -> bool {
    let stmts = &mut out.blocks[body.index()].stmts;
    let save = stmts.iter_mut().rfind(|s| matches!(s,
        Statement::Assign { place, .. } if place.local == frame
    ));
    let Some(Statement::Assign {
        place, rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(_), operands }, ..
    }) = save else {
        return false;
    };
    if !place.is_plain_local() || !operands.iter().all(|op| match op {
        Operand::Const(_) => true,
        Operand::Copy(src) => src.is_plain_local() && src.local != frame,
        _ => false,
    }) {
        return false;
    }
    *place = row;
    true
}

// Write checked arithmetic straight into the counter. The old value is
// read before the assignment and a failed operation still traps.
pub(super) fn update_counter(ctx: &mut EmitCtx<'_>, id: LocalId, op: BinOp, amount: u32) {
    ctx.assign(Place::local(id), Rvalue::BinaryOp {
        op,
        lhs: Operand::copy_local(id),
        rhs: Operand::Const(ConstValue::U32(amount)),
    });
}

// A full buffer holds iterations 0, stride, ..., (slots-1)*stride. The
// next aligned iteration is slots*stride. Keep indices 0, 2, 4, ...,
// double the stride, and append this iteration only for even capacities.
// An odd capacity leaves it exactly halfway to the next checkpoint.
pub(super) fn insert_checkpoint(
    ctx: &mut EmitCtx<'_>,
    iter: LocalId,
    buffer: LocalId,
    len: LocalId,
    stride: LocalId,
    slots: usize,
    snapshot: Rvalue,
) {
    let append = |c: &mut EmitCtx<'_>| {
        c.assign(Place::local(buffer).index(len), snapshot);
        update_counter(c, len, BinOp::CheckedAdd, 1);
    };
    let zero = Operand::Const(ConstValue::U32(0));
    if slots == 1 {
        let empty = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(len), zero);
        ctx.branch_if(Operand::copy_local(empty), append, |_| {});
        return;
    }
    let rem = ctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(iter), Operand::copy_local(stride));
    let aligned = ctx.binop(BinOp::Eq, Type::Bool, Operand::copy_local(rem), zero);
    ctx.branch_if(Operand::copy_local(aligned), |c| {
        let capacity = Operand::Const(ConstValue::U32(slots as u32));
        let full = c.binop(BinOp::Ge, Type::Bool, Operand::copy_local(len), capacity.clone());
        let compact = |c: &mut EmitCtx<'_>| compact_buffer(c, buffer, len, stride, capacity);
        if slots & 1 == 0 {
            c.branch_if(Operand::copy_local(full), compact, |_| {});
            append(c);
        } else {
            c.branch_if(Operand::copy_local(full), compact, append);
        }
    }, |_| {});
}

fn compact_buffer(c: &mut EmitCtx<'_>, buffer: LocalId, len: LocalId, stride: LocalId, capacity: Operand) {
    let j = c.assign_new("__ad_cj", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(1))));
    let header = c.func.add_block();
    let body = c.func.add_block();
    let done = c.func.add_block();
    c.func.blocks[c.cur_bb.index()].set_term(Terminator::Goto(header));
    c.cur_bb = header;
    let src = c.binop(BinOp::CheckedMul, Type::U32, Operand::copy_local(j), Operand::Const(ConstValue::U32(2)));
    let more = c.binop(BinOp::Lt, Type::Bool, Operand::copy_local(src), capacity);
    c.func.blocks[header.index()].set_term(Terminator::Branch {
        cond: Operand::copy_local(more), then_block: body, else_block: done, span: c.span,
    });
    c.cur_bb = body;
    let entry = Operand::Copy(Place::local(buffer).index(src));
    c.assign(Place::local(buffer).index(j), Rvalue::Use(entry));
    update_counter(c, j, BinOp::CheckedAdd, 1);
    c.func.blocks[body.index()].set_term(Terminator::Goto(header));
    c.cur_bb = done;
    c.assign(Place::local(len), Rvalue::Use(Operand::copy_local(j)));
    update_counter(c, stride, BinOp::CheckedMul, 2);
}

// Every replay request precedes loop exit. Checkpoint k holds iteration
// k * stride, except a single pinned checkpoint always serves slot zero.
pub(super) fn checkpoint_slot(ctx: &mut EmitCtx<'_>, iter: LocalId, stride: LocalId, slots: usize) -> LocalId {
    if slots == 1 {
        ctx.assign_new("__ad_bk", Type::U32, Rvalue::Use(Operand::Const(ConstValue::U32(0))))
    } else {
        ctx.binop(BinOp::CheckedDiv, Type::U32, Operand::copy_local(iter), Operand::copy_local(stride))
    }
}

pub(super) fn window_floor(ctx: &mut EmitCtx<'_>, end: LocalId, capacity: usize) -> LocalId {
    let width = Operand::Const(ConstValue::U32(capacity as u32));
    let exceeds = ctx.binop(BinOp::Gt, Type::Bool, Operand::copy_local(end), width.clone());
    ctx.select_val(
        Operand::copy_local(exceeds),
        Type::U32,
        |c| Operand::copy_local(c.binop(BinOp::CheckedSub, Type::U32, Operand::copy_local(end), width)),
        |_| Operand::Const(ConstValue::U32(0)),
    )
}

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
    // When only the header can exit and only the other block can
    // complete a trip, every completed frame has both blocks' saves.
    // A partial final frame contains only the header's work.
    let straight = lp.body.len() == 2
        && lp.exits.len() == 1 && lp.exits.contains(&lp.header)
        && !lp.latches.contains(&lp.header);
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
    // A loop-invariant input can be overwritten on the path to return.
    // Include such values in the real checkpoint layout before budgeting.
    let mut modified = collect_indirectly_mutated_locals(work);
    for &b in &post_blocks {
        let bb = &work.blocks[b.index()];
        for stmt in &bb.stmts {
            record_stmt_defs(stmt, &mut modified);
        }
        record_term_defs(&bb.terminator, &mut modified);
    }
    let live_state = replay_live_locals(work, lp, modified);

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
    let cp_ty = Type::Struct(cp_sid);
    let trips = super::counted::fixed_trip_count(work, cfg);
    // A proven counted loop always enters the comparison-only header.
    // Each completed row contains the entire body. Drop both visit tags
    // and reconstruct a scaled result only if that avoids replay.
    let mut scaled = None;
    let state = tape_bytes(module, orig, [&cp_ty])?;
    let candidate = trips.filter(|&n| straight && !work.is_fast_math && n > 0)
        .and_then(|n| Some((n, *lp.latches.first()?)))
        .and_then(|(n, body)| Some((n, scale::saved_scale(work, body, needs.get(&body)?)?)));
    if let Some((n, (slot, scale))) = candidate {
        // Price both field lists at their ABI offsets before interning the
        // chosen struct. Charge the actual struct and arrays below.
        let fits = |fields: &[Type]| {
            let row = tape_bytes(module, orig, [&Type::Tuple(fields.to_vec())])?;
            plan_loop_budget_with_trips(remaining, row, state, true, trips, &orig.name, span)
                .map(|plan| plan.window_iters == n)
        };
        let compact: Vec<_> = slot_field.iter().filter(|(&sid, _)| sid != slot)
            .map(|(_, &f)| iter_field_tys[f as usize].clone()).collect();
        if !fits(&iter_field_tys)? && fits(&compact)? {
            scaled = Some((slot, scale));
            iter_field_tys = compact;
            took_field.clear();
            slot_field.remove(&slot);
            for (i, field) in slot_field.values_mut().enumerate() {
                *field = i as u32;
            }
            stored_values -= 1;
        }
    }
    let iter_sid = add_frame_struct(module, format!("__ad_if_{}_{}", orig.id.0, module.structs.len()), &iter_field_tys, span);
    let iter_fr_ty = Type::Struct(iter_sid);
    let cp = plan_loop_budget_with_trips(
        remaining,
        tape_bytes(module, orig, [&iter_fr_ty])?,
        state,
        true,
        trips,
        &orig.name,
        span,
    )?;
    let checkpoint_slots = cp.checkpoint_slots;
    let window_iters = cp.window_iters;
    // The counted-loop proof includes every write to the induction
    // variable. A complete tape never wraps and needs no replay path.
    let complete = trips.is_some_and(|n| n > 0 && n <= window_iters);
    let cp_arr_ty = Type::Array(Box::new(cp_ty), checkpoint_slots as u32);
    let single_snapshot = complete && straight && checkpoint_slots == 1;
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
        if !single_snapshot {
            let z_cp = emit_zero_struct(module, ctx.func, ctx.cur_bb, cp_sid, span);
            let cp_init: Vec<Operand> = (0..checkpoint_slots).map(|_| z_cp.clone()).collect();
            ctx.assign(Place::local(cp_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(cp_sid)), operands: cp_init });
            ctx.assign(Place::local(cp_len), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
            ctx.assign(Place::local(cp_stride), Rvalue::Use(Operand::Const(ConstValue::U32(1))));
        }
        let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
        let win_init: Vec<Operand> = (0..window_iters).map(|_| z_fr.clone()).collect();
        ctx.assign(Place::local(win_buf), Rvalue::Aggregate { kind: AggregateKind::Array(Type::Struct(iter_sid)), operands: win_init });
        ctx.assign(Place::local(exit_frame), Rvalue::Use(z_fr.clone()));
        ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
        ctx.assign(Place::local(cur_iter), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(total_iters), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
        ctx.assign(Place::local(win_start), Rvalue::Use(Operand::Const(ConstValue::U32(0))));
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
        let mut operands = vec![Operand::copy_local(cur_iter)];
        operands.extend(live_state.iter().map(|&ll| Operand::copy_local(map_local(ll))));
        let snapshot = Rvalue::Aggregate { kind: AggregateKind::Struct(cp_sid), operands };
        if single_snapshot {
            // The fixed loop enters exactly once and never refills. Build
            // its sole slot from the actual entry state instead of zeroes.
            let first = ctx.assign_new("__ad_initial", Type::Struct(cp_sid), snapshot);
            ctx.assign(Place::local(cp_buf), Rvalue::Aggregate {
                kind: AggregateKind::Array(Type::Struct(cp_sid)),
                operands: vec![Operand::copy_local(first)],
            });
        } else {
            insert_checkpoint(&mut ctx, cur_iter, cp_buf, cp_len, cp_stride, checkpoint_slots, snapshot);
        }
        if !straight {
            let z_fr = emit_zero_struct(module, ctx.func, ctx.cur_bb, iter_sid, span);
            ctx.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
        }

        let next_win_start = ctx.cur_bb;
        let body_bbs: BTreeMap<BlockId, BlockId> = topo_body.iter().map(|&b| (b, ctx.func.add_block())).collect();
        let repeat = if single_snapshot {
            body_bbs[&lp.header]
        } else if checkpoint_slots == 1 {
            next_win_start
        } else {
            fwd_loop_hdr
        };
        ctx.func.blocks[next_win_start.index()].set_term(Terminator::Goto(body_bbs[&lp.header]));

        // Emit forward iteration body (records into `iter_frame`; on latch writes `win_buf[iter % W]`; on exit writes `exit_frame`).
        emit_loop_body_forward(
            module, work, lp, &topo_body, &body_bbs, &needs, &took_field, &slot_field, iter_frame,
            &map_local,
            &mut |c, from| {
                let slot = if complete {
                    cur_iter
                } else {
                    c.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(cur_iter), Operand::Const(ConstValue::U32(window_iters as u32)))
                };
                let row = Place::local(win_buf).index(slot);
                let packed = complete && scaled.is_some()
                    && pack_window_row(c.func, body_bbs[&from], iter_frame, row.clone());
                if !packed {
                    c.assign(row, Rvalue::Use(Operand::copy_local(iter_frame)));
                }
                update_counter(c, cur_iter, BinOp::CheckedAdd, 1);
                repeat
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
        // A bypass can leave the exit frame untouched, so even a
        // straight loop must check the header marker here.
        let exit_blocks = if straight { std::slice::from_ref(&lp.header) } else { &topo_body };
        if scaled.is_none() {
            emit_reverse_iter_frame(module, work, exit_blocks, &needs, Some(&took_field), &slot_field, &Place::local(exit_frame), None, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut ctx);
        }
        ctx.assign(Place::local(rev_iter), Rvalue::Use(Operand::copy_local(total_iters)));
        // The forward ring already holds the final window. Compute its
        // lower bound once, when reverse traversal actually needs it.
        if !complete {
            let start = window_floor(&mut ctx, total_iters, window_iters);
            ctx.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(start)));
        }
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
        update_counter(&mut sctx, rev_iter, BinOp::CheckedSub, 1);

        let slot = if complete {
            rev_iter
        } else {
            // Reverse indices strictly decrease, starting below total_iters.
            // Each refill ends just past the current index, so only the lower
            // bound can be crossed on the next step.
            let miss = sctx.binop(BinOp::Lt, Type::Bool, Operand::copy_local(rev_iter), Operand::copy_local(win_start));

            sctx.branch_if(
                Operand::copy_local(miss),
                |mc| {
                    let best_k = checkpoint_slot(mc, rev_iter, cp_stride, checkpoint_slots);
                    let snap = mc.assign_new("__ad_rs", Type::Struct(cp_sid), Rvalue::Use(Operand::Copy(Place::local(cp_buf).index(best_k))));
                    mc.assign(Place::local(replay_iter), Rvalue::Use(Operand::Copy(Place::local(snap).field(0))));
                    for (fi, &ll) in live_state.iter().enumerate() {
                        mc.assign(Place::local(map_local(ll)), Rvalue::Use(Operand::Copy(Place::local(snap).field((fi + 1) as u32))));
                    }
                    // `seg_start = max(replay_iter, (rev_iter + 1).saturating_sub(window_iters))`.
                    let target_end = mc.binop(BinOp::CheckedAdd, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(1)));
                    let cand = window_floor(mc, target_end, window_iters);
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
                    if !straight {
                        let z_fr = emit_zero_struct(module, rzc.func, rzc.cur_bb, iter_sid, span);
                        rzc.assign(Place::local(iter_frame), Rvalue::Use(z_fr));
                    }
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
                            update_counter(c, replay_iter, BinOp::CheckedAdd, 1);
                            rhdr
                        },
                        &|_, _, _| rdone,
                        mc.func,
                    );
                    mc.cur_bb = rdone;
                    mc.assign(Place::local(win_start), Rvalue::Use(Operand::copy_local(seg_start)));
                },
                |_| {},
            );

            sctx.binop(BinOp::CheckedRem, Type::U32, Operand::copy_local(rev_iter), Operand::Const(ConstValue::U32(window_iters as u32)))
        };
        // No row can be overwritten during reverse traversal of a
        // complete window. Its index changes only on the next trip.
        let row = Place::local(win_buf).index(slot);
        let frame = if complete && scaled.is_some() {
            row
        } else {
            Place::local(sctx.assign_new("__ad_lf", Type::Struct(iter_sid), Rvalue::Use(Operand::Copy(row))))
        };
        let guards = (!straight).then_some(&took_field);
        let product = scaled.as_ref().map(|(slot, scale)| (*slot, scale.emit(&mut sctx, &frame, &slot_field)));
        emit_reverse_iter_frame(module, work, &topo_body, &needs, guards, &slot_field, &frame, product, active_locals, &adj_local, &map_local, tmap, &rev_info, &mut sctx);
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

    super::join::join_blocks(&mut out);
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
