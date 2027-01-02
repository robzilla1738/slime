//! Native LLVM stackless heap-frame coroutine lowering (`S04`).
//!
//! Lowers statically pollable `TaskSpawn` (including `discard` guards) and
//! `TaskScopeRun` roots (and their transitive suspending callees) to compact
//! heap frames run directly on `slime-rt-tasks`'s non-fiber poll loop
//! (`slime_task_scope_spawn` / `slime_task_scope_spawn_guarded`, zero OS fiber
//! stacks for supported waits: `ChanRecvWait`, `ChanSendWait`, `ChanSelectWait`,
//! `LockAcquire`, `LockWith`, `TaskScopeJoin`, `TaskScopeRun`).
//!
//! Native frame header (`24 B`, align 8, zero-initialized by `calloc` at root):
//!   `0`: ptr `child_frame` (walked and freed on cancel by `__slime_ncoro_free_children`)
//!   `8`: ptr `child_step`
//!   `16`: i32 `state` (`0` = initial entry)
//!   `20`: i32 `_pad`
//!
//! Poll signature:
//!   `define internal i32 @__slime_ncoro_<fid>(ptr %__slime_frame, ptr %__slime_task, ptr %worker_failed, ptr %__slime_ret_out)`
//! Returns `0` when done (or trapped with `%worker_failed[0] != 0`), `1` when
//! parked (`SLIME_POLL_PENDING`), and `3` when cancelled (`SLIME_POLL_CANCELLED`).

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use slime_mir::{
    align_up, FuncId, Function, MirIntrinsic, Module, Operand, Place, Terminator, TrapCode, Type,
};

use crate::emit::{
    llvm_type, llvm_type_size_align, shaped_storage_layout, shaped_storage_type,
    task_failure::Workers, wasm_coro::{CoroPlan, FrameLayout, SuspendKind, NATIVE_FRAME_HDR_BYTES},
    CodegenError, CodegenOptions, CoroMode, FnEmitter, SoaLayouts, Target, TrapMsgs,
};

const TFRAME_OFF_CANCELLED: u32 = 12;
const TFRAME_OFF_BYTES: u32 = 16;
const FRAME_OFF_CHILD_STEP: u32 = 8;
const FRAME_OFF_STATE: u32 = 16;
const LOCK_HDR_BYTES_NATIVE: u32 = 32;
const CANCEL_SLOT_FREE_CHILDREN: i32 = -65536;

pub(crate) fn emit_native_coro_decls(
    out: &mut String,
    plan: &CoroPlan,
    already_declared_now: bool,
) {
    if plan.native_roots.is_empty() {
        return;
    }
    if (plan.uses_chan_recv_wait || plan.uses_chan_send_wait || plan.uses_chan_select)
        && !already_declared_now
    {
        let _ = writeln!(out, "declare i64 @slime_monotonic_now_ns()");
    }
    if plan.uses_chan_recv_wait {
        let _ = writeln!(
            out,
            "declare i32 @slime_chan_poll_recv_wait(ptr, i64, i1, i64, i64, i1, ptr)"
        );
    }
    if plan.uses_chan_send_wait {
        let _ = writeln!(
            out,
            "declare i32 @slime_chan_poll_send_wait(ptr, i64, ptr, i1, i64, i64, i1, ptr)"
        );
        let _ = writeln!(
            out,
            "declare i32 @slime_chan_take_send_wait_result(ptr, i64, ptr)"
        );
    }
    if plan.uses_chan_select {
        let _ = writeln!(
            out,
            "declare i32 @slime_chan_poll_select(ptr, i64, i64, i1, i64, i64, i1)"
        );
        let _ = writeln!(out, "declare void @slime_chan_select_disarm(ptr, i64, i64)");
    }
    if plan.uses_scope_join || plan.uses_task_scope_run {
        let _ = writeln!(out, "declare i32 @slime_task_scope_poll_join(ptr, i64, ptr, ptr)");
    }
    if plan.uses_lock_poll {
        let _ = writeln!(out, "declare i1 @slime_lock_poll_acquire(ptr, i64)");
    }
    if plan.uses_lock_with_coro || plan.uses_chan_select || plan.uses_scope_join || plan.uses_task_scope_run {
        let _ = writeln!(out, "declare i1 @slime_frame_disarm_on_cancel(ptr, i32)");
    }
}

pub(crate) fn emit_native_coro_helpers(out: &mut String, m: &Module, plan: &CoroPlan) {
    if plan.native_roots.is_empty() {
        return;
    }
    if !plan.needs_child_free.is_empty() {
        let _ = writeln!(
            out,
            "define internal void @__slime_ncoro_free_children(ptr %tframe, i32 %slot, ptr %unused) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %bp = getelementptr i8, ptr %tframe, i32 {TFRAME_OFF_BYTES}");
        let _ = writeln!(out, "  %root = load ptr, ptr %bp, align 8");
        let _ = writeln!(out, "  %rn = icmp eq ptr %root, null");
        let _ = writeln!(out, "  br i1 %rn, label %done, label %first");
        let _ = writeln!(out, "first:");
        let _ = writeln!(out, "  %c0 = load ptr, ptr %root, align 8");
        let _ = writeln!(out, "  store ptr null, ptr %root, align 8");
        let _ = writeln!(out, "  br label %loop");
        let _ = writeln!(out, "loop:");
        let _ = writeln!(out, "  %cur = phi ptr [ %c0, %first ], [ %nxt, %step ]");
        let _ = writeln!(out, "  %end = icmp eq ptr %cur, null");
        let _ = writeln!(out, "  br i1 %end, label %done, label %step");
        let _ = writeln!(out, "step:");
        let _ = writeln!(out, "  %nxt = load ptr, ptr %cur, align 8");
        let _ = writeln!(out, "  call void @__slime_free(ptr %cur)");
        let _ = writeln!(out, "  br label %loop");
        let _ = writeln!(out, "done:");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}\n");
    }
    if plan.needs_unlock_cb {
        let _ = writeln!(
            out,
            "define internal void @__slime_ncoro_unlock_cb(ptr %tframe, i32 %slot, ptr %blk) nounwind #0 {{"
        );
        let _ = writeln!(out, "  %tp = getelementptr i8, ptr %blk, i64 8");
        let _ = writeln!(out, "  store atomic i64 0, ptr %tp release, align 8");
        let _ = writeln!(out, "  %lk = load ptr, ptr %blk, align 8");
        let _ = writeln!(out, "  %tid = load i64, ptr %tframe, align 8");
        let _ = writeln!(out, "  call i1 @slime_lock_release(ptr %lk, i64 %tid)");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}\n");
    }

    if plan.uses_chan_select {
        out.push_str(
            "define internal void @__slime_nsel_oc(ptr %tframe, i32 %slot, ptr %sel_blk) nounwind #0 {\n\
             \x20 %chans = load ptr, ptr %sel_blk, align 8\n\
             \x20 %np = getelementptr i8, ptr %sel_blk, i64 8\n\
             \x20 %n = load i64, ptr %np, align 8\n\
             \x20 %tid = load i64, ptr %tframe, align 8\n\
             \x20 call void @slime_chan_select_disarm(ptr %chans, i64 %n, i64 %tid)\n\
             \x20 ret void\n\
             }\n\n",
        );
    }
    if plan.uses_scope_join && !plan.uses_scope_dl_join {
        out.push_str(
            "define internal void @__slime_njoin_oc(ptr %tframe, i32 %slot, ptr %sc) nounwind #0 {\n\
             \x20 call void @slime_task_scope_destroy(ptr %sc)\n\
             \x20 ret void\n\
             }\n\n",
        );
    }
    if plan.uses_scope_dl_join {
        out.push_str(
            "define internal void @__slime_njoin_dl_oc(ptr %tframe, i32 %slot, ptr %wrap) nounwind #0 {\n\
             \x20 %raw = load ptr, ptr %wrap, align 8\n\
             \x20 %ws_p = getelementptr i8, ptr %wrap, i64 16\n\
             \x20 %ws = load ptr, ptr %ws_p, align 8\n\
             \x20 %has_ws = icmp ne ptr %ws, null\n\
             \x20 br i1 %has_ws, label %jw, label %fin\n\
             jw:\n\
             \x20 %ch_p = getelementptr i8, ptr %wrap, i64 8\n\
             \x20 %ch = load ptr, ptr %ch_p, align 8\n\
             \x20 call void @slime_chan_close(ptr %ch, i64 0)\n\
             \x20 %wtt = alloca i64, align 8\n\
             \x20 %wtm = alloca ptr, align 8\n\
             \x20 call i32 @slime_task_scope_join_all(ptr %ws, ptr %wtt, ptr %wtm, ptr null)\n\
             \x20 call void @slime_task_scope_destroy(ptr %ws)\n\
             \x20 call void @slime_chan_destroy(ptr %ch)\n\
             \x20 %wc_p = getelementptr i8, ptr %wrap, i64 24\n\
             \x20 %wc = load ptr, ptr %wc_p, align 8\n\
             \x20 call void @__slime_free(ptr %wc)\n\
             \x20 br label %fin\n\
             fin:\n\
             \x20 call void @slime_task_scope_destroy(ptr %raw)\n\
             \x20 call void @__slime_free(ptr %wrap)\n\
             \x20 ret void\n\
             }\n\n",
        );
    }

    for f in &m.functions {
        let Some(intr) = &f.intrinsic else { continue };
        match intr {
            MirIntrinsic::TaskSpawn { task_fn, on_cancel, .. }
                if plan.is_native_root(*task_fn) =>
            {
                emit_task_wrapper(
                    out,
                    m,
                    plan,
                    &format!("__slime_ntask_wrap_{}", f.id.0),
                    *task_fn,
                    on_cancel.map(|_| format!("@__slime_cancel_wrap_{}", f.id.0)),
                    false,
                );
            }
            MirIntrinsic::TaskScopeRun { tasks, .. } => {
                for (i, &tf) in tasks.iter().enumerate() {
                    if plan.is_native_root(tf) {
                        emit_task_wrapper(
                            out,
                            m,
                            plan,
                            &format!("__slime_nsrun_{}_{i}", f.id.0),
                            tf,
                            None,
                            true,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn emit_task_wrapper(
    out: &mut String,
    m: &Module,
    plan: &CoroPlan,
    sym: &str,
    task_fn: FuncId,
    on_cancel_sym: Option<String>,
    is_srun: bool,
) {
    let tf = &m.functions[task_fn.index()];
    let layout = &plan.layouts[&task_fn];
    let _ = writeln!(out, "define internal i32 @{sym}(ptr %tframe, ptr %ctx_p) nounwind #0 {{");
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %bp = getelementptr i8, ptr %tframe, i32 {TFRAME_OFF_BYTES}");
    let _ = writeln!(out, "  %fr = load ptr, ptr %bp, align 8");
    let _ = writeln!(out, "  %stp = getelementptr i8, ptr %fr, i32 {FRAME_OFF_STATE}");
    let _ = writeln!(out, "  %st = load i32, ptr %stp, align 4");
    let _ = writeln!(out, "  %first = icmp eq i32 %st, 0");
    let _ = writeln!(out, "  br i1 %first, label %init, label %poll");
    let _ = writeln!(out, "init:");
    if let Some(oc) = on_cancel_sym {
        let _ = writeln!(
            out,
            "  call i1 @slime_frame_register_on_cancel(ptr %tframe, i32 0, ptr @__slime_tlabel, ptr {oc}, ptr %ctx_p)"
        );
    }
    if plan.needs_child_free.contains(&task_fn) {
        let _ = writeln!(
            out,
            "  call i1 @slime_frame_register_on_cancel(ptr %tframe, i32 {CANCEL_SLOT_FREE_CHILDREN}, ptr @__slime_tlabel, ptr @__slime_ncoro_free_children, ptr %tframe)"
        );
    }
    if let Some(p0) = tf.param_locals().first() {
        if let Some(&off) = layout.local_offsets.get(&p0.id) {
            if is_srun {
                let _ = writeln!(out, "  %arg = load i64, ptr %ctx_p, align 8");
            } else {
                let _ = writeln!(out, "  %arg = ptrtoint ptr %ctx_p to i64");
            }
            let _ = writeln!(out, "  %p0p = getelementptr i8, ptr %fr, i32 {off}");
            let _ = writeln!(out, "  store i64 %arg, ptr %p0p, align 8");
        }
    }
    let _ = writeln!(out, "  br label %poll");
    let _ = writeln!(out, "poll:");
    crate::limits::emit_worker_state(out, "%wf");
    let _ = writeln!(out, "  %rc_slot = alloca i32, align 4");
    let _ = writeln!(out, "  store i32 0, ptr %rc_slot, align 4");
    let _ = writeln!(
        out,
        "  %ps = call i32 @__slime_ncoro_{}(ptr %fr, ptr %tframe, ptr %wf, ptr %rc_slot)",
        task_fn.0
    );
    let _ = writeln!(out, "  %is_park = icmp eq i32 %ps, 1");
    let _ = writeln!(out, "  br i1 %is_park, label %ret_park, label %chk_cn");
    let _ = writeln!(out, "ret_park:");
    let _ = writeln!(out, "  ret i32 0");
    let _ = writeln!(out, "chk_cn:");
    let _ = writeln!(out, "  %is_cn = icmp eq i32 %ps, 3");
    let _ = writeln!(out, "  br i1 %is_cn, label %ret_cn, label %done");
    let _ = writeln!(out, "ret_cn:");
    let _ = writeln!(out, "  ret i32 3");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  %tc = load i32, ptr %wf, align 4");
    let _ = writeln!(out, "  %rc = load i32, ptr %rc_slot, align 4");
    let _ = writeln!(out, "  %tc_bad = icmp ne i32 %tc, 0");
    let _ = writeln!(out, "  %err = select i1 %tc_bad, i32 %tc, i32 %rc");
    let _ = writeln!(out, "  %bad = icmp ne i32 %err, 0");
    let _ = writeln!(out, "  br i1 %bad, label %trapped, label %ok");
    let _ = writeln!(out, "trapped:");
    if is_srun {
        let _ = writeln!(out, "  %trap_p = getelementptr i8, ptr %ctx_p, i64 8");
        let _ = writeln!(
            out,
            "  %old = cmpxchg ptr %trap_p, i32 0, i32 %err acq_rel acquire, align 4"
        );
    }
    let _ = writeln!(out, "  ret i32 4");
    let _ = writeln!(out, "ok:");
    let _ = writeln!(out, "  ret i32 2");
    let _ = writeln!(out, "}}\n");
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_native_coro(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    plan: &CoroPlan,
    workers: &Workers,
    tbaa: &mut crate::tbaa::Tbaa,
    fn_facts: Option<&crate::facts::proved::FnFacts>,
    attr_group: usize,
    slice_checks: &mut BTreeSet<(u32, u32)>,
    pending_retain_fns: &mut Vec<String>,
    sroa_enum_rets: &HashMap<FuncId, (slime_mir::EnumId, u32)>,
    layouts: &SoaLayouts,
    trap_table: &mut slime_mir::TrapTable,
    sources: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
    trap_msgs: Option<&mut TrapMsgs>,
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
) -> Result<(), CodegenError> {
    let layout = plan
        .layout(f.id)
        .ok_or_else(|| CodegenError::new(format!("missing native coro layout for {}", f.name)))?;
    let mut dispatch_arms: Vec<(u32, String)> = Vec::new();
    let mut extra_defs: Vec<String> = Vec::new();
    let mut next_state: u32 = 1;
    let mut next_lock_slot: i32 = 1;
    let cleanup = workers.cleanup(m, f);

    if let Some(ff) = fn_facts {
        ff.install_alias_scopes(tbaa, None);
    } else {
        tbaa.clear_active_alias_scopes();
    }
    let mut em = FnEmitter::new(
        m,
        f,
        options,
        tbaa,
        slice_checks,
        pending_retain_fns,
        sroa_enum_rets,
        layouts,
        trap_table,
        sources,
        trap_sources,
        trap_msgs,
    );
    em.coro_mode = Some(CoroMode::Native);
    em.worker = Some(&cleanup);
    em.fault_inject = fault_inject;
    em.record_files = record_files;

    for l in &f.locals {
        let shape = em.view_shapes[l.id.index()].as_ref();
        let (sz, al) = shaped_storage_layout(m, &l.ty, Target::Native, shape);
        if sz == 0 {
            continue;
        }
        if let Some(&off) = layout.local_offsets.get(&l.id) {
            let _ = writeln!(em.out, "  %l{} = getelementptr i8, ptr %__slime_frame, i32 {off}", l.id.0);
        } else {
            let lty = shaped_storage_type(m, &l.ty, shape);
            let _ = writeln!(em.out, "  %l{} = alloca {lty}, align {}", l.id.0, al.max(1));
        }
    }

    let mut allocs = String::new();
    std::mem::swap(&mut em.out, &mut allocs);

    for block in &f.blocks {
        em.cur_block = Some(block.id.0);
        let _ = writeln!(em.out, "bb{}:", block.id.0);
        for (si, stmt) in block.stmts.iter().enumerate() {
            em.cur_stmt = si;
            em.cur_span = stmt.span();
            em.emit_stmt(stmt)?;
        }
        em.cur_span = block.terminator.span();
        if let Terminator::Call { callee, args, dst, next, .. } = &block.terminator {
            if let Some(kind) = plan.classify_call(m, f, callee) {
                emit_suspend_call(
                    &mut em,
                    plan,
                    layout,
                    workers,
                    kind,
                    args,
                    dst.as_ref(),
                    next.0,
                    &mut next_state,
                    &mut next_lock_slot,
                    &mut dispatch_arms,
                    &mut extra_defs,
                )?;
                if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
                    return Err(CodegenError::new("foreign element borrow must end at a call"));
                }
                continue;
            }
        }
        em.emit_term(&block.terminator)?;
        if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
            return Err(CodegenError::new("foreign element borrow must end at a call"));
        }
    }

    let literals = std::mem::take(&mut em.literals);
    let scratch = std::mem::take(&mut em.scratch);
    let blocks_ir = std::mem::take(&mut em.out);
    drop(em);
    tbaa.clear_active_alias_scopes();

    let _ = writeln!(
        out,
        "define internal i32 @__slime_ncoro_{}(ptr %__slime_frame, ptr %__slime_task, ptr %worker_failed, ptr %__slime_ret_out) nounwind #{attr_group} {{",
        f.id.0
    );
    let _ = writeln!(out, "entry_allocas:");
    out.push_str(&scratch);
    out.push_str(&allocs);
    let _ = writeln!(out, "  %__slime_st_p = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_STATE}");
    let _ = writeln!(out, "  %__slime_st = load i32, ptr %__slime_st_p, align 4");
    let _ = writeln!(out, "  switch i32 %__slime_st, label %bb{} [", f.entry_block.0);
    for (sid, lbl) in &dispatch_arms {
        let _ = writeln!(out, "    i32 {sid}, label %{lbl}");
    }
    let _ = writeln!(out, "  ]");
    out.push_str(&blocks_ir);
    let _ = writeln!(out, "}}\n");
    for def in extra_defs {
        out.push_str(&def);
    }

    for (bytes, id) in literals {
        let n = bytes.len().max(1);
        let _ = write!(out, "@.slime.str.{}.{id}.ncoro = private unnamed_addr constant [{n} x i8] c\"", f.id.0);
        if bytes.is_empty() {
            out.push_str("\\00");
        } else {
            for &b in &bytes {
                if (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\' {
                    out.push(b as char);
                } else {
                    let _ = write!(out, "\\{b:02X}");
                }
            }
        }
        let _ = writeln!(out, "\", align 1");
    }
    Ok(())
}

fn emit_load_tid_and_cancelled(em: &mut FnEmitter<'_>) -> (String, String) {
    let tid = em.next_tmp();
    let cp = em.next_tmp();
    let cb = em.next_tmp();
    let cn = em.next_tmp();
    let _ = writeln!(em.out, "  {tid} = load i64, ptr %__slime_task, align 8");
    let _ = writeln!(em.out, "  {cp} = getelementptr i8, ptr %__slime_task, i32 {TFRAME_OFF_CANCELLED}");
    let _ = writeln!(em.out, "  {cb} = load atomic i8, ptr {cp} acquire, align 1");
    let _ = writeln!(em.out, "  {cn} = icmp ne i8 {cb}, 0");
    (tid, cn)
}

/// Computes `(has_dl, now_ns)` branching cleanly from `pred_lbl`.
fn emit_deadline_now_from(em: &mut FnEmitter<'_>, pred_lbl: &str, dl: &str) -> (String, String) {
    let has_dl = em.next_tmp();
    let dl_now = em.next_lbl("dl_now");
    let dl_join = em.next_lbl("dl_join");
    let _ = writeln!(em.out, "  {has_dl} = icmp ne i64 {dl}, -1");
    let _ = writeln!(em.out, "  br i1 {has_dl}, label %{dl_now}, label %{dl_join}");
    let _ = writeln!(em.out, "{dl_now}:");
    let nv = em.next_tmp();
    let _ = writeln!(em.out, "  {nv} = call i64 @slime_monotonic_now_ns()");
    let _ = writeln!(em.out, "  br label %{dl_join}");
    let _ = writeln!(em.out, "{dl_join}:");
    let now = em.next_tmp();
    let _ = writeln!(em.out, "  {now} = phi i64 [ 0, %{pred_lbl} ], [ {nv}, %{dl_now} ]");
    (has_dl, now)
}

fn emit_park(em: &mut FnEmitter<'_>, sid: u32) {
    let stp = em.next_tmp();
    let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_STATE}");
    let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
    let _ = writeln!(em.out, "  ret i32 1");
}

fn emit_store_dst(em: &mut FnEmitter<'_>, dst: Option<&Place>, val: &str) -> Result<(), CodegenError> {
    if let Some(d) = dst {
        let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
        em.store_place(d, &dp, &dt, val);
        em.finish_writes(false);
    }
    Ok(())
}

fn emit_lock_try_poll(
    em: &mut FnEmitter<'_>,
    blk_off: u32,
    sid: u32,
    try_lbl: &str,
    ok_lbl: &str,
) {
    let cn_ret = em.next_lbl("la_cn");
    let poll_lbl = em.next_lbl("la_poll");
    let self_trap = em.next_lbl("la_self");
    let acq_lbl = em.next_lbl("la_acq");
    let park_lbl = em.next_lbl("la_park");
    let poison_lbl = em.next_lbl("la_poison");

    let _ = writeln!(em.out, "  br label %{try_lbl}");
    let _ = writeln!(em.out, "{try_lbl}:");
    let (tid, cn) = emit_load_tid_and_cancelled(em);
    let _ = writeln!(em.out, "  br i1 {cn}, label %{cn_ret}, label %{poll_lbl}");
    let _ = writeln!(em.out, "{cn_ret}:");
    let _ = writeln!(em.out, "  ret i32 3");
    let _ = writeln!(em.out, "{poll_lbl}:");
    let bs = em.next_tmp();
    let blk = em.next_tmp();
    let tp = em.next_tmp();
    let owner = em.next_tmp();
    let is_self = em.next_tmp();
    let _ = writeln!(em.out, "  {bs} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
    let _ = writeln!(em.out, "  {blk} = load ptr, ptr {bs}, align 8");
    let _ = writeln!(em.out, "  {tp} = getelementptr i8, ptr {blk}, i64 8");
    let _ = writeln!(em.out, "  {owner} = load atomic i64, ptr {tp} acquire, align 8");
    let _ = writeln!(em.out, "  {is_self} = icmp eq i64 {owner}, {tid}");
    let _ = writeln!(em.out, "  br i1 {is_self}, label %{self_trap}, label %{acq_lbl}");
    let _ = writeln!(em.out, "{self_trap}:");
    let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::Panic as u32);
    let _ = writeln!(em.out, "  ret i32 0");
    let _ = writeln!(em.out, "{acq_lbl}:");
    let lk = em.next_tmp();
    let got = em.next_tmp();
    let _ = writeln!(em.out, "  {lk} = load ptr, ptr {blk}, align 8");
    let _ = writeln!(em.out, "  {got} = call i1 @slime_lock_poll_acquire(ptr {lk}, i64 {tid})");
    let chk_poison = em.next_lbl("la_chk_p");
    let _ = writeln!(em.out, "  br i1 {got}, label %{chk_poison}, label %{park_lbl}");
    let _ = writeln!(em.out, "{park_lbl}:");
    emit_park(em, sid);
    let _ = writeln!(em.out, "{chk_poison}:");
    let pp = em.next_tmp();
    let pcode = em.next_tmp();
    let poisoned = em.next_tmp();
    let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {blk}, i64 16");
    let _ = writeln!(em.out, "  {pcode} = load i64, ptr {pp}, align 8");
    let _ = writeln!(em.out, "  {poisoned} = icmp ne i64 {pcode}, 0");
    let _ = writeln!(em.out, "  br i1 {poisoned}, label %{poison_lbl}, label %{ok_lbl}");
    let _ = writeln!(em.out, "{poison_lbl}:");
    let _ = writeln!(em.out, "  call i1 @slime_lock_release(ptr {lk}, i64 {tid})");
    let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::Panic as u32);
    let _ = writeln!(em.out, "  ret i32 0");
    let _ = writeln!(em.out, "{ok_lbl}:");
    let _ = writeln!(em.out, "  store atomic i64 {tid}, ptr {tp} release, align 8");
}

#[allow(clippy::too_many_arguments)]
fn emit_child_drive_native(
    em: &mut FnEmitter<'_>,
    layout: &FrameLayout,
    ret_ty: &Type,
    lock_cleanup: Option<(u32, i32)>,
    dst: Option<&Place>,
    next_bb: u32,
    next_state: &mut u32,
    dispatch_arms: &mut Vec<(u32, String)>,
) -> Result<(), CodegenError> {
    let ret_lty = llvm_type(em.m, ret_ty);
    let is_void = ret_lty == "{}";
    let drive_lbl = em.next_lbl("nc_drive");
    let park_lbl = em.next_lbl("nc_park");
    let fin_lbl = em.next_lbl("nc_fin");
    let cn_lbl = em.next_lbl("nc_cn");
    let trap_lbl = em.next_lbl("nc_trap");
    let ok_lbl = em.next_lbl("nc_ok");
    let sid = *next_state;
    *next_state += 1;
    dispatch_arms.push((sid, drive_lbl.clone()));

    let _ = writeln!(em.out, "  br label %{drive_lbl}");
    let _ = writeln!(em.out, "{drive_lbl}:");
    let cf = em.next_tmp();
    let cpp = em.next_tmp();
    let cp = em.next_tmp();
    let ret_p = if is_void {
        "null".to_owned()
    } else {
        let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
        let rp = em.next_tmp();
        let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
        rp
    };
    let _ = writeln!(em.out, "  {cf} = load ptr, ptr %__slime_frame, align 8");
    let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_CHILD_STEP}");
    let _ = writeln!(em.out, "  {cp} = load ptr, ptr {cpp}, align 8");
    let st = em.next_tmp();
    let _ = writeln!(
        em.out,
        "  {st} = call i32 {cp}(ptr {cf}, ptr %__slime_task, ptr %worker_failed, ptr {ret_p})"
    );
    let is_p = em.next_tmp();
    let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {st}, 1");
    let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{fin_lbl}");
    let _ = writeln!(em.out, "{park_lbl}:");
    emit_park(em, sid);
    let _ = writeln!(em.out, "{fin_lbl}:");
    let _ = writeln!(em.out, "  call void @__slime_free(ptr {cf})");
    let _ = writeln!(em.out, "  store ptr null, ptr %__slime_frame, align 8");
    let _ = writeln!(em.out, "  store ptr null, ptr {cpp}, align 8");
    let release_lock = |em: &mut FnEmitter<'_>, poison: bool| {
        if let Some((blk_off, slot)) = lock_cleanup {
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {slot})");
            let bs = em.next_tmp();
            let blk = em.next_tmp();
            let _ = writeln!(em.out, "  {bs} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  {blk} = load ptr, ptr {bs}, align 8");
            if poison {
                let tc = em.next_tmp();
                let tc64 = em.next_tmp();
                let pp = em.next_tmp();
                let _ = writeln!(em.out, "  {tc} = load i32, ptr %worker_failed, align 4");
                let _ = writeln!(em.out, "  {tc64} = zext i32 {tc} to i64");
                let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {blk}, i64 16");
                let _ = writeln!(em.out, "  store i64 {tc64}, ptr {pp}, align 8");
            }
            let tp = em.next_tmp();
            let lk = em.next_tmp();
            let tid = em.next_tmp();
            let _ = writeln!(em.out, "  {tp} = getelementptr i8, ptr {blk}, i64 8");
            let _ = writeln!(em.out, "  store atomic i64 0, ptr {tp} release, align 8");
            let _ = writeln!(em.out, "  {lk} = load ptr, ptr {blk}, align 8");
            let _ = writeln!(em.out, "  {tid} = load i64, ptr %__slime_task, align 8");
            let _ = writeln!(em.out, "  call i1 @slime_lock_release(ptr {lk}, i64 {tid})");
        }
    };
    let is_cn = em.next_tmp();
    let chk_trap = em.next_lbl("nc_chkt");
    let _ = writeln!(em.out, "  {is_cn} = icmp eq i32 {st}, 3");
    let _ = writeln!(em.out, "  br i1 {is_cn}, label %{cn_lbl}, label %{chk_trap}");
    let _ = writeln!(em.out, "{cn_lbl}:");
    release_lock(em, false);
    let _ = writeln!(em.out, "  ret i32 3");
    let _ = writeln!(em.out, "{chk_trap}:");
    let tc = em.next_tmp();
    let is_tc = em.next_tmp();
    let _ = writeln!(em.out, "  {tc} = load i32, ptr %worker_failed, align 4");
    let _ = writeln!(em.out, "  {is_tc} = icmp ne i32 {tc}, 0");
    let _ = writeln!(em.out, "  br i1 {is_tc}, label %{trap_lbl}, label %{ok_lbl}");
    let _ = writeln!(em.out, "{trap_lbl}:");
    release_lock(em, true);
    let _ = writeln!(em.out, "  ret i32 0");
    let _ = writeln!(em.out, "{ok_lbl}:");
    release_lock(em, false);
    if !is_void {
        let (_, al) = llvm_type_size_align(em.m, ret_ty, Target::Native);
        let rv = em.next_tmp();
        let _ = writeln!(em.out, "  {rv} = load {ret_lty}, ptr {ret_p}, align {}", al.max(1));
        emit_store_dst(em, dst, &rv)?;
    }
    let _ = writeln!(em.out, "  br label %bb{next_bb}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_suspend_call(
    em: &mut FnEmitter<'_>,
    plan: &CoroPlan,
    layout: &FrameLayout,
    workers: &Workers,
    kind: SuspendKind,
    args: &[Operand],
    dst: Option<&Place>,
    next_bb: u32,
    next_state: &mut u32,
    next_lock_slot: &mut i32,
    dispatch_arms: &mut Vec<(u32, String)>,
    extra_defs: &mut Vec<String>,
) -> Result<(), CodegenError> {
    let mut alloc_state = |lbl: String, arms: &mut Vec<(u32, String)>| -> u32 {
        let id = *next_state;
        *next_state += 1;
        arms.push((id, lbl));
        id
    };

    match kind {
        SuspendKind::ChanRecvWait { elem_ty } => {
            let (ch_i64, _) = em.eval_operand(&args[0])?;
            let (dl_i64, _) = em.eval_operand(&args[1])?;
            let (out_ptr, _) = em.eval_operand(&args[2])?;
            if em.m.type_needs_drop(&elem_ty) {
                em.emit_table_drops(&out_ptr, &elem_ty);
            }
            let ch_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let out_off = layout.wait_out_off.ok_or_else(|| CodegenError::new("missing wait_out slot"))?;
            let dl_off = layout.wait_dl_off.ok_or_else(|| CodegenError::new("missing wait_dl slot"))?;
            let ch_p = em.next_tmp();
            let ch_slot = em.next_tmp();
            let out_slot = em.next_tmp();
            let dl_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {ch_p} = inttoptr i64 {ch_i64} to ptr");
            let _ = writeln!(em.out, "  {ch_slot} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  store ptr {ch_p}, ptr {ch_slot}, align 8");
            let _ = writeln!(em.out, "  {out_slot} = getelementptr i8, ptr %__slime_frame, i32 {out_off}");
            let _ = writeln!(em.out, "  store ptr {out_ptr}, ptr {out_slot}, align 8");
            let _ = writeln!(em.out, "  {dl_slot} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  store i64 {dl_i64}, ptr {dl_slot}, align 8");

            let try_lbl = em.next_lbl("nrw_try");
            let park_lbl = em.next_lbl("nrw_park");
            let chk_oom = em.next_lbl("nrw_oomchk");
            let oom_lbl = em.next_lbl("nrw_oom");
            let res_lbl = em.next_lbl("nrw_res");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms);

            let _ = writeln!(em.out, "  br label %{try_lbl}");
            let _ = writeln!(em.out, "{try_lbl}:");
            let cs = em.next_tmp();
            let ch = em.next_tmp();
            let os = em.next_tmp();
            let op = em.next_tmp();
            let ds = em.next_tmp();
            let dl = em.next_tmp();
            let _ = writeln!(em.out, "  {cs} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  {ch} = load ptr, ptr {cs}, align 8");
            let _ = writeln!(em.out, "  {os} = getelementptr i8, ptr %__slime_frame, i32 {out_off}");
            let _ = writeln!(em.out, "  {op} = load ptr, ptr {os}, align 8");
            let _ = writeln!(em.out, "  {ds} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  {dl} = load i64, ptr {ds}, align 8");
            let (tid, cn) = emit_load_tid_and_cancelled(em);
            let (has_dl, now) = emit_deadline_now_from(em, &try_lbl, &dl);
            let rc = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {rc} = call i32 @slime_chan_poll_recv_wait(ptr {ch}, i64 {tid}, i1 {has_dl}, i64 {dl}, i64 {now}, i1 {cn}, ptr {op})"
            );
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {rc}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{chk_oom}");
            let _ = writeln!(em.out, "{park_lbl}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{chk_oom}:");
            let is_oom = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {rc}, -4");
            let _ = writeln!(em.out, "  br i1 {is_oom}, label %{oom_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{res_lbl}:");
            emit_store_dst(em, dst, &rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::ChanSendWait { elem_ty } => {
            let (ch_i64, _) = em.eval_operand(&args[0])?;
            let (item_v, _) = em.eval_operand(&args[1])?;
            let (dl_i64, _) = em.eval_operand(&args[2])?;
            let (out_ptr, _) = em.eval_operand(&args[3])?;
            if em.m.type_needs_drop(&elem_ty) {
                em.emit_table_drops(&out_ptr, &elem_ty);
            }
            let send_off = layout.send_buf_off.ok_or_else(|| CodegenError::new("missing send_buf slot"))?;
            let ch_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let out_off = layout.wait_out_off.ok_or_else(|| CodegenError::new("missing wait_out slot"))?;
            let send_p = em.next_tmp();
            let _ = writeln!(em.out, "  {send_p} = getelementptr i8, ptr %__slime_frame, i32 {send_off}");
            let (sz, al) = llvm_type_size_align(em.m, &elem_ty, Target::Native);
            if sz > 0 {
                let lty = llvm_type(em.m, &elem_ty);
                let _ = writeln!(em.out, "  store {lty} {item_v}, ptr {send_p}, align {}", al.max(1));
            }
            let ch_p = em.next_tmp();
            let ch_slot = em.next_tmp();
            let out_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {ch_p} = inttoptr i64 {ch_i64} to ptr");
            let _ = writeln!(em.out, "  {ch_slot} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  store ptr {ch_p}, ptr {ch_slot}, align 8");
            let _ = writeln!(em.out, "  {out_slot} = getelementptr i8, ptr %__slime_frame, i32 {out_off}");
            let _ = writeln!(em.out, "  store ptr {out_ptr}, ptr {out_slot}, align 8");

            let entry_lbl = em.next_lbl("nsw_entry");
            let _ = writeln!(em.out, "  br label %{entry_lbl}");
            let _ = writeln!(em.out, "{entry_lbl}:");
            let (tid, cn) = emit_load_tid_and_cancelled(em);
            let (has_dl, now) = emit_deadline_now_from(em, &entry_lbl, &dl_i64);
            let rc0 = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {rc0} = call i32 @slime_chan_poll_send_wait(ptr {ch_p}, i64 {tid}, ptr {send_p}, i1 {has_dl}, i64 {dl_i64}, i64 {now}, i1 {cn}, ptr {out_ptr})"
            );
            let res_lbl = em.next_lbl("nsw_res");
            let park_lbl = em.next_lbl("nsw_park");
            let chk_oom = em.next_lbl("nsw_oomchk");
            let oom_lbl = em.next_lbl("nsw_oom");
            let done_lbl = em.next_lbl("nsw_done");
            let res_zero = em.next_lbl("nsw_zero");
            let res_cn = em.next_lbl("nsw_cn");
            let res_stay = em.next_lbl("nsw_stay");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);

            let p0 = em.next_tmp();
            let _ = writeln!(em.out, "  {p0} = icmp eq i32 {rc0}, 0");
            let _ = writeln!(em.out, "  br i1 {p0}, label %{park_lbl}, label %{chk_oom}");
            let _ = writeln!(em.out, "{park_lbl}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{chk_oom}:");
            let is_oom = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {rc0}, -4");
            let _ = writeln!(em.out, "  br i1 {is_oom}, label %{oom_lbl}, label %{done_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{res_lbl}:");
            let rcs = em.next_tmp();
            let rch = em.next_tmp();
            let ros = em.next_tmp();
            let rop = em.next_tmp();
            let rtid = em.next_tmp();
            let rc1 = em.next_tmp();
            let _ = writeln!(em.out, "  {rcs} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  {rch} = load ptr, ptr {rcs}, align 8");
            let _ = writeln!(em.out, "  {ros} = getelementptr i8, ptr %__slime_frame, i32 {out_off}");
            let _ = writeln!(em.out, "  {rop} = load ptr, ptr {ros}, align 8");
            let _ = writeln!(em.out, "  {rtid} = load i64, ptr %__slime_task, align 8");
            let _ = writeln!(
                em.out,
                "  {rc1} = call i32 @slime_chan_take_send_wait_result(ptr {rch}, i64 {rtid}, ptr {rop})"
            );
            let z1 = em.next_tmp();
            let _ = writeln!(em.out, "  {z1} = icmp eq i32 {rc1}, 0");
            let _ = writeln!(em.out, "  br i1 {z1}, label %{res_zero}, label %{done_lbl}");
            let _ = writeln!(em.out, "{res_zero}:");
            let (_, rcn) = emit_load_tid_and_cancelled(em);
            let _ = writeln!(em.out, "  br i1 {rcn}, label %{res_cn}, label %{res_stay}");
            let _ = writeln!(em.out, "{res_cn}:");
            let _ = writeln!(em.out, "  ret i32 3");
            let _ = writeln!(em.out, "{res_stay}:");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{done_lbl}:");
            let fin_rc = em.next_tmp();
            let _ = writeln!(em.out, "  {fin_rc} = phi i32 [ {rc0}, %{chk_oom} ], [ {rc1}, %{res_lbl} ]");
            emit_store_dst(em, dst, &fin_rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::LockAcquire => {
            let (lk_i64, _) = em.eval_operand(&args[0])?;
            let blk = em.next_tmp();
            let blk_off = layout.lock_blk_off.ok_or_else(|| CodegenError::new("missing lock_blk slot"))?;
            let bs = em.next_tmp();
            let _ = writeln!(em.out, "  {blk} = inttoptr i64 {lk_i64} to ptr");
            let _ = writeln!(em.out, "  {bs} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  store ptr {blk}, ptr {bs}, align 8");
            let try_lbl = em.next_lbl("nla_try");
            let ok_lbl = em.next_lbl("nla_ok");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms);
            emit_lock_try_poll(em, blk_off, sid, &try_lbl, &ok_lbl);
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::LockWith { elem_ty, callback } => {
            let (lk_i64, _) = em.eval_operand(&args[0])?;
            let (extra_i64, _) = em.eval_operand(&args[1])?;
            let blk_off = layout.lock_blk_off.ok_or_else(|| CodegenError::new("missing lock_blk slot"))?;
            let ex_off = layout.lock_extra_off.ok_or_else(|| CodegenError::new("missing lock_extra slot"))?;
            let blk = em.next_tmp();
            let bs0 = em.next_tmp();
            let es0 = em.next_tmp();
            let _ = writeln!(em.out, "  {blk} = inttoptr i64 {lk_i64} to ptr");
            let _ = writeln!(em.out, "  {bs0} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  store ptr {blk}, ptr {bs0}, align 8");
            let _ = writeln!(em.out, "  {es0} = getelementptr i8, ptr %__slime_frame, i32 {ex_off}");
            let _ = writeln!(em.out, "  store i64 {extra_i64}, ptr {es0}, align 8");

            let try_lbl = em.next_lbl("nlw_try");
            let run_lbl = em.next_lbl("nlw_run");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms);
            emit_lock_try_poll(em, blk_off, sid, &try_lbl, &run_lbl);

            let (_, elem_al) = llvm_type_size_align(em.m, &elem_ty, Target::Native);
            let pay_off = align_up(LOCK_HDR_BYTES_NATIVE, elem_al.max(1));
            let cb_fn = &em.m.functions[callback.index()];
            let cb_ret_lty = llvm_type(em.m, &cb_fn.ret_ty);
            let cb_is_void = cb_ret_lty == "{}";
            let bsr = em.next_tmp();
            let blk_now = em.next_tmp();
            let pay_now = em.next_tmp();
            let esr = em.next_tmp();
            let ex_v = em.next_tmp();
            let _ = writeln!(em.out, "  {bsr} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  {blk_now} = load ptr, ptr {bsr}, align 8");
            let _ = writeln!(em.out, "  {pay_now} = getelementptr i8, ptr {blk_now}, i32 {pay_off}");
            let _ = writeln!(em.out, "  {esr} = getelementptr i8, ptr %__slime_frame, i32 {ex_off}");
            let _ = writeln!(em.out, "  {ex_v} = load i64, ptr {esr}, align 8");

            if let Some(cb_layout) = plan.layout(callback) {
                let lock_slot = *next_lock_slot;
                *next_lock_slot += 1;
                let _ = writeln!(
                    em.out,
                    "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {lock_slot}, ptr @__slime_tlabel, ptr @__slime_ncoro_unlock_cb, ptr {blk_now})"
                );
                let cfr = em.next_tmp();
                let _ = writeln!(em.out, "  {cfr} = call ptr @__slime_alloc(i64 {})", cb_layout.total_bytes);
                let _ = writeln!(
                    em.out,
                    "  call void @llvm.memset.p0.p0.i64(ptr {cfr}, i8 0, i64 {NATIVE_FRAME_HDR_BYTES}, i1 false)"
                );
                if let Some(p0) = cb_fn.param_locals().first() {
                    if let Some(&off) = cb_layout.local_offsets.get(&p0.id) {
                        let p0p = em.next_tmp();
                        let _ = writeln!(em.out, "  {p0p} = getelementptr i8, ptr {cfr}, i32 {off}");
                        let _ = writeln!(em.out, "  store ptr {pay_now}, ptr {p0p}, align 8");
                    }
                }
                if let Some(p1) = cb_fn.param_locals().get(1) {
                    if let Some(&off) = cb_layout.local_offsets.get(&p1.id) {
                        let p1p = em.next_tmp();
                        let _ = writeln!(em.out, "  {p1p} = getelementptr i8, ptr {cfr}, i32 {off}");
                        let _ = writeln!(em.out, "  store i64 {ex_v}, ptr {p1p}, align 8");
                    }
                }
                let _ = writeln!(em.out, "  store ptr {cfr}, ptr %__slime_frame, align 8");
                let cpp = em.next_tmp();
                let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_CHILD_STEP}");
                let _ = writeln!(em.out, "  store ptr @__slime_ncoro_{}, ptr {cpp}, align 8", callback.0);
                emit_child_drive_native(
                    em,
                    layout,
                    &cb_fn.ret_ty,
                    Some((blk_off, lock_slot)),
                    dst,
                    next_bb,
                    next_state,
                    dispatch_arms,
                )?;
            } else {
                let use_worker = workers.contains(callback);
                let sym = if use_worker {
                    format!("@__slime.worker.{}", callback.0)
                } else {
                    format!("@{}", cb_fn.name)
                };
                let w_arg = if use_worker { ", ptr %worker_failed" } else { "" };
                let rv_opt = if cb_is_void {
                    let _ = writeln!(em.out, "  call void {sym}(ptr {pay_now}, i64 {ex_v}{w_arg})");
                    None
                } else {
                    let rv = em.next_tmp();
                    let _ = writeln!(em.out, "  {rv} = call {cb_ret_lty} {sym}(ptr {pay_now}, i64 {ex_v}{w_arg})");
                    Some(rv)
                };
                let tp = em.next_tmp();
                let lk = em.next_tmp();
                let tid = em.next_tmp();
                let _ = writeln!(em.out, "  {tp} = getelementptr i8, ptr {blk_now}, i64 8");
                let _ = writeln!(em.out, "  {lk} = load ptr, ptr {blk_now}, align 8");
                let _ = writeln!(em.out, "  {tid} = load i64, ptr %__slime_task, align 8");
                if use_worker {
                    let tc = em.next_tmp();
                    let bad = em.next_tmp();
                    let plbl = em.next_lbl("nlw_sp");
                    let rlbl = em.next_lbl("nlw_sr");
                    let _ = writeln!(em.out, "  {tc} = load i32, ptr %worker_failed, align 4");
                    let _ = writeln!(em.out, "  {bad} = icmp ne i32 {tc}, 0");
                    let _ = writeln!(em.out, "  br i1 {bad}, label %{plbl}, label %{rlbl}");
                    let _ = writeln!(em.out, "{plbl}:");
                    let tc64 = em.next_tmp();
                    let pp = em.next_tmp();
                    let _ = writeln!(em.out, "  {tc64} = zext i32 {tc} to i64");
                    let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {blk_now}, i64 16");
                    let _ = writeln!(em.out, "  store i64 {tc64}, ptr {pp}, align 8");
                    let _ = writeln!(em.out, "  store atomic i64 0, ptr {tp} release, align 8");
                    let _ = writeln!(em.out, "  call i1 @slime_lock_release(ptr {lk}, i64 {tid})");
                    let _ = writeln!(em.out, "  ret i32 0");
                    let _ = writeln!(em.out, "{rlbl}:");
                }
                let _ = writeln!(em.out, "  store atomic i64 0, ptr {tp} release, align 8");
                let _ = writeln!(em.out, "  call i1 @slime_lock_release(ptr {lk}, i64 {tid})");
                if let Some(rv) = rv_opt {
                    emit_store_dst(em, dst, &rv)?;
                }
                let _ = writeln!(em.out, "  br label %bb{next_bb}");
            }
        }
        SuspendKind::CoroCall(fid) => {
            let cf = &em.m.functions[fid.index()];
            let clayout = plan
                .layout(fid)
                .ok_or_else(|| CodegenError::new("missing callee native coro layout"))?;
            let cfr = em.next_tmp();
            let _ = writeln!(em.out, "  {cfr} = call ptr @__slime_alloc(i64 {})", clayout.total_bytes);
            let _ = writeln!(
                em.out,
                "  call void @llvm.memset.p0.p0.i64(ptr {cfr}, i8 0, i64 {NATIVE_FRAME_HDR_BYTES}, i1 false)"
            );
            for (a, p) in args.iter().zip(cf.param_locals().iter()) {
                if matches!(p.ty, Type::Unit) {
                    continue;
                }
                let (v, ty) = em.eval_operand(a)?;
                if let Some(&off) = clayout.local_offsets.get(&p.id) {
                    let plty = llvm_type(em.m, &ty);
                    let (_, al) = llvm_type_size_align(em.m, &ty, Target::Native);
                    let pp = em.next_tmp();
                    let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {cfr}, i32 {off}");
                    let _ = writeln!(em.out, "  store {plty} {v}, ptr {pp}, align {}", al.max(1));
                }
            }
            let _ = writeln!(em.out, "  store ptr {cfr}, ptr %__slime_frame, align 8");
            let cpp = em.next_tmp();
            let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_CHILD_STEP}");
            let _ = writeln!(em.out, "  store ptr @__slime_ncoro_{}, ptr {cpp}, align 8", fid.0);
            emit_child_drive_native(
                em,
                layout,
                &cf.ret_ty,
                None,
                dst,
                next_bb,
                next_state,
                dispatch_arms,
            )?;
        }
        SuspendKind::ChanSelectWait => {
            let (chans_ptr, _) = em.eval_operand(&args[0])?;
            let (cnt_i64, _) = em.eval_operand(&args[1])?;
            let (dl_i64, _) = em.eval_operand(&args[2])?;
            let ch_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let cnt_off = layout.wait_out_off.ok_or_else(|| CodegenError::new("missing wait_out slot"))?;
            let dl_off = layout.wait_dl_off.ok_or_else(|| CodegenError::new("missing wait_dl slot"))?;
            let sel_blk = em.next_tmp();
            let cnt_slot = em.next_tmp();
            let dl_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {sel_blk} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  store ptr {chans_ptr}, ptr {sel_blk}, align 8");
            let _ = writeln!(em.out, "  {cnt_slot} = getelementptr i8, ptr %__slime_frame, i32 {cnt_off}");
            let _ = writeln!(em.out, "  store i64 {cnt_i64}, ptr {cnt_slot}, align 8");
            let _ = writeln!(em.out, "  {dl_slot} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  store i64 {dl_i64}, ptr {dl_slot}, align 8");
            let sel_slot = *next_lock_slot;
            *next_lock_slot += 1;
            let _ = writeln!(
                em.out,
                "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {sel_slot}, ptr @__slime_tlabel, ptr @__slime_nsel_oc, ptr {sel_blk})"
            );
            let try_lbl = em.next_lbl("nsel_try");
            let park_lbl = em.next_lbl("nsel_park");
            let fin_lbl = em.next_lbl("nsel_fin");
            let oom_lbl = em.next_lbl("nsel_oom");
            let res_lbl = em.next_lbl("nsel_res");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms);
            let _ = writeln!(em.out, "  br label %{try_lbl}");
            let _ = writeln!(em.out, "{try_lbl}:");
            let sb = em.next_tmp();
            let chp = em.next_tmp();
            let ns = em.next_tmp();
            let nv = em.next_tmp();
            let ds = em.next_tmp();
            let dl = em.next_tmp();
            let _ = writeln!(em.out, "  {sb} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  {chp} = load ptr, ptr {sb}, align 8");
            let _ = writeln!(em.out, "  {ns} = getelementptr i8, ptr %__slime_frame, i32 {cnt_off}");
            let _ = writeln!(em.out, "  {nv} = load i64, ptr {ns}, align 8");
            let _ = writeln!(em.out, "  {ds} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  {dl} = load i64, ptr {ds}, align 8");
            let (tid, cn) = emit_load_tid_and_cancelled(em);
            let (has_dl, now) = emit_deadline_now_from(em, &try_lbl, &dl);
            let rc = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {rc} = call i32 @slime_chan_poll_select(ptr {chp}, i64 {nv}, i64 {tid}, i1 {has_dl}, i64 {dl}, i64 {now}, i1 {cn})"
            );
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {rc}, -5");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{fin_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{fin_lbl}:");
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {sel_slot})");
            let is_oom = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {rc}, -4");
            let _ = writeln!(em.out, "  br i1 {is_oom}, label %{oom_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{res_lbl}:");
            emit_store_dst(em, dst, &rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::TaskScopeJoin => {
            let (sc_i64, _) = em.eval_operand(&args[0])?;
            let sc_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let st_off = layout.wait_out_off.ok_or_else(|| CodegenError::new("missing wait_out slot"))?;
            let sc_p = em.next_tmp();
            let sc_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {sc_p} = inttoptr i64 {sc_i64} to ptr");
            let _ = writeln!(em.out, "  {sc_slot} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
            let _ = writeln!(em.out, "  store ptr {sc_p}, ptr {sc_slot}, align 8");
            let j_slot = *next_lock_slot;
            *next_lock_slot += 1;
            let oc_sym = if plan.uses_scope_dl_join { "@__slime_njoin_dl_oc" } else { "@__slime_njoin_oc" };
            let _ = writeln!(
                em.out,
                "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {j_slot}, ptr @__slime_tlabel, ptr {oc_sym}, ptr {sc_p})"
            );
            let try1 = em.next_lbl("nj_try1");
            let park1 = em.next_lbl("nj_park1");
            let chk1 = em.next_lbl("nj_chk1");
            let oom_lbl = em.next_lbl("nj_oom");
            let done_lbl = em.next_lbl("nj_done");
            let sid1 = alloc_state(try1.clone(), dispatch_arms);
            let _ = writeln!(em.out, "  br label %{try1}");
            let _ = writeln!(em.out, "{try1}:");
            let ss1 = em.next_tmp();
            let hv1 = em.next_tmp();
            let raw1 = if plan.uses_scope_dl_join {
                let r = em.next_tmp();
                let _ = writeln!(em.out, "  {ss1} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
                let _ = writeln!(em.out, "  {hv1} = load ptr, ptr {ss1}, align 8");
                let _ = writeln!(em.out, "  {r} = load ptr, ptr {hv1}, align 8");
                r
            } else {
                let _ = writeln!(em.out, "  {ss1} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
                let _ = writeln!(em.out, "  {hv1} = load ptr, ptr {ss1}, align 8");
                hv1.clone()
            };
            let tid1 = em.next_tmp();
            let tt1 = em.next_tmp();
            let tm1 = em.next_tmp();
            let st1 = em.next_tmp();
            let p1 = em.next_tmp();
            let _ = writeln!(em.out, "  {tid1} = load i64, ptr %__slime_task, align 8");
            let _ = writeln!(em.out, "  {tt1} = alloca i64, align 8");
            let _ = writeln!(em.out, "  {tm1} = alloca ptr, align 8");
            let _ = writeln!(em.out, "  {st1} = call i32 @slime_task_scope_poll_join(ptr {raw1}, i64 {tid1}, ptr {tt1}, ptr {tm1})");
            let _ = writeln!(em.out, "  {p1} = icmp eq i32 {st1}, -1");
            let _ = writeln!(em.out, "  br i1 {p1}, label %{park1}, label %{chk1}");
            let _ = writeln!(em.out, "{park1}:");
            emit_park(em, sid1);
            let _ = writeln!(em.out, "{chk1}:");
            let o1 = em.next_tmp();
            let _ = writeln!(em.out, "  {o1} = icmp eq i32 {st1}, -4");
            let _ = writeln!(em.out, "  br i1 {o1}, label %{oom_lbl}, label %{done_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{done_lbl}:");
            if plan.uses_scope_dl_join {
                let st_slot = em.next_tmp();
                let st64 = em.next_tmp();
                let ws_p = em.next_tmp();
                let ws = em.next_tmp();
                let has_ws = em.next_tmp();
                let jw = em.next_lbl("nj_jw");
                let try2 = em.next_lbl("nj_try2");
                let park2 = em.next_lbl("nj_park2");
                let chk2 = em.next_lbl("nj_chk2");
                let jw_fin = em.next_lbl("nj_jwfin");
                let fin_lbl = em.next_lbl("nj_fin");
                let sid2 = alloc_state(try2.clone(), dispatch_arms);
                let _ = writeln!(em.out, "  {st_slot} = getelementptr i8, ptr %__slime_frame, i32 {st_off}");
                let _ = writeln!(em.out, "  {st64} = sext i32 {st1} to i64");
                let _ = writeln!(em.out, "  store i64 {st64}, ptr {st_slot}, align 8");
                let _ = writeln!(em.out, "  {ws_p} = getelementptr i8, ptr {hv1}, i64 16");
                let _ = writeln!(em.out, "  {ws} = load ptr, ptr {ws_p}, align 8");
                let _ = writeln!(em.out, "  {has_ws} = icmp ne ptr {ws}, null");
                let _ = writeln!(em.out, "  br i1 {has_ws}, label %{jw}, label %{fin_lbl}");
                let _ = writeln!(em.out, "{jw}:");
                let ch_p = em.next_tmp();
                let ch = em.next_tmp();
                let _ = writeln!(em.out, "  {ch_p} = getelementptr i8, ptr {hv1}, i64 8");
                let _ = writeln!(em.out, "  {ch} = load ptr, ptr {ch_p}, align 8");
                let _ = writeln!(em.out, "  call void @slime_chan_close(ptr {ch}, i64 0)");
                let _ = writeln!(em.out, "  br label %{try2}");
                let _ = writeln!(em.out, "{try2}:");
                let ss2 = em.next_tmp();
                let w2 = em.next_tmp();
                let wsp2 = em.next_tmp();
                let ws2 = em.next_tmp();
                let tid2 = em.next_tmp();
                let tt2 = em.next_tmp();
                let tm2 = em.next_tmp();
                let st2 = em.next_tmp();
                let p2 = em.next_tmp();
                let _ = writeln!(em.out, "  {ss2} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
                let _ = writeln!(em.out, "  {w2} = load ptr, ptr {ss2}, align 8");
                let _ = writeln!(em.out, "  {wsp2} = getelementptr i8, ptr {w2}, i64 16");
                let _ = writeln!(em.out, "  {ws2} = load ptr, ptr {wsp2}, align 8");
                let _ = writeln!(em.out, "  {tid2} = load i64, ptr %__slime_task, align 8");
                let _ = writeln!(em.out, "  {tt2} = alloca i64, align 8");
                let _ = writeln!(em.out, "  {tm2} = alloca ptr, align 8");
                let _ = writeln!(em.out, "  {st2} = call i32 @slime_task_scope_poll_join(ptr {ws2}, i64 {tid2}, ptr {tt2}, ptr {tm2})");
                let _ = writeln!(em.out, "  {p2} = icmp eq i32 {st2}, -1");
                let _ = writeln!(em.out, "  br i1 {p2}, label %{park2}, label %{chk2}");
                let _ = writeln!(em.out, "{park2}:");
                emit_park(em, sid2);
                let _ = writeln!(em.out, "{chk2}:");
                let o2 = em.next_tmp();
                let _ = writeln!(em.out, "  {o2} = icmp eq i32 {st2}, -4");
                let _ = writeln!(em.out, "  br i1 {o2}, label %{oom_lbl}, label %{jw_fin}");
                let _ = writeln!(em.out, "{jw_fin}:");
                let chp2 = em.next_tmp();
                let ch2 = em.next_tmp();
                let wcp = em.next_tmp();
                let wc = em.next_tmp();
                let _ = writeln!(em.out, "  {chp2} = getelementptr i8, ptr {w2}, i64 8");
                let _ = writeln!(em.out, "  {ch2} = load ptr, ptr {chp2}, align 8");
                let _ = writeln!(em.out, "  call void @slime_task_scope_destroy(ptr {ws2})");
                let _ = writeln!(em.out, "  call void @slime_chan_destroy(ptr {ch2})");
                let _ = writeln!(em.out, "  {wcp} = getelementptr i8, ptr {w2}, i64 24");
                let _ = writeln!(em.out, "  {wc} = load ptr, ptr {wcp}, align 8");
                let _ = writeln!(em.out, "  call void @__slime_free(ptr {wc})");
                let _ = writeln!(em.out, "  br label %{fin_lbl}");
                let _ = writeln!(em.out, "{fin_lbl}:");
                let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {j_slot})");
                let sf = em.next_tmp();
                let wf = em.next_tmp();
                let rf = em.next_tmp();
                let spf = em.next_tmp();
                let sv64 = em.next_tmp();
                let sv = em.next_tmp();
                let top = em.next_tmp();
                let tov = em.next_tmp();
                let snz = em.next_tmp();
                let tob = em.next_tmp();
                let tor = em.next_tmp();
                let out_rc = em.next_tmp();
                let _ = writeln!(em.out, "  {sf} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
                let _ = writeln!(em.out, "  {wf} = load ptr, ptr {sf}, align 8");
                let _ = writeln!(em.out, "  {rf} = load ptr, ptr {wf}, align 8");
                let _ = writeln!(em.out, "  {spf} = getelementptr i8, ptr %__slime_frame, i32 {st_off}");
                let _ = writeln!(em.out, "  {sv64} = load i64, ptr {spf}, align 8");
                let _ = writeln!(em.out, "  {sv} = trunc i64 {sv64} to i32");
                let _ = writeln!(em.out, "  {top} = getelementptr i8, ptr {wf}, i64 32");
                let _ = writeln!(em.out, "  {tov} = load atomic i64, ptr {top} acquire, align 8");
                let _ = writeln!(em.out, "  call void @slime_task_scope_destroy(ptr {rf})");
                let _ = writeln!(em.out, "  call void @__slime_free(ptr {wf})");
                let _ = writeln!(em.out, "  {snz} = icmp ne i32 {sv}, 0");
                let _ = writeln!(em.out, "  {tob} = icmp ne i64 {tov}, 0");
                let _ = writeln!(em.out, "  {tor} = select i1 {tob}, i32 3, i32 0");
                let _ = writeln!(em.out, "  {out_rc} = select i1 {snz}, i32 {sv}, i32 {tor}");
                emit_store_dst(em, dst, &out_rc)?;
                let _ = writeln!(em.out, "  br label %bb{next_bb}");
            } else {
                let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {j_slot})");
                let _ = writeln!(em.out, "  call void @slime_task_scope_destroy(ptr {raw1})");
                emit_store_dst(em, dst, &st1)?;
                let _ = writeln!(em.out, "  br label %bb{next_bb}");
            }
        }
        SuspendKind::TaskScopeRun { intr_fid, tasks, on_cancel } => {
            let (arg_i64, _) = em.eval_operand(&args[0])?;
            let sc_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let ctx_off = layout.srun_ctx_off.ok_or_else(|| CodegenError::new("missing srun_ctx slot"))?;
            let sctx = em.next_tmp();
            let tp = em.next_tmp();
            let sc = em.next_tmp();
            let sc_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {sctx} = getelementptr i8, ptr %__slime_frame, i32 {ctx_off}");
            let _ = writeln!(em.out, "  store i64 {arg_i64}, ptr {sctx}, align 8");
            let _ = writeln!(em.out, "  {tp} = getelementptr i8, ptr {sctx}, i64 8");
            let _ = writeln!(em.out, "  store i32 0, ptr {tp}, align 4");
            let _ = writeln!(em.out, "  {sc} = call ptr @slime_task_scope_create_closed(ptr null)");
            let _ = writeln!(em.out, "  {sc_slot} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
            let _ = writeln!(em.out, "  store ptr {sc}, ptr {sc_slot}, align 8");
            for (i, &tf) in tasks.iter().enumerate() {
                if let Some(fb) = plan.root_frame_bytes(tf) {
                    let _ = writeln!(
                        em.out,
                        "  call i64 @slime_task_scope_spawn(ptr {sc}, i32 {fb}, ptr @__slime_tlabel, ptr @__slime_nsrun_{}_{i}, ptr {sctx})",
                        intr_fid.0
                    );
                } else {
                    let _ = writeln!(
                        em.out,
                        "  call i64 @slime_task_scope_spawn_fiber(ptr {sc}, i32 0, ptr @__slime_tlabel, ptr @__slime_srun_{}_{i}, ptr {sctx})",
                        intr_fid.0
                    );
                }
            }
            let try_lbl = em.next_lbl("nsr_try");
            let park_lbl = em.next_lbl("nsr_park");
            let chk_oom = em.next_lbl("nsr_chk");
            let oom_lbl = em.next_lbl("nsr_oom");
            let fin_lbl = em.next_lbl("nsr_fin");
            let unw_lbl = em.next_lbl("nsr_unw");
            let out_lbl = em.next_lbl("nsr_out");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms);
            let oc_sym = format!("__slime_nsrun_oc_{}_{sid}", em.f.id.0);
            let mut oc_def = format!(
                "define internal void @{oc_sym}(ptr %tframe, i32 %slot, ptr %fr) nounwind #0 {{\n\
                 \x20 %sp = getelementptr i8, ptr %fr, i32 {sc_off}\n\
                 \x20 %s = load ptr, ptr %sp, align 8\n\
                 \x20 call void @slime_task_scope_destroy(ptr %s)\n"
            );
            if (0..tasks.len()).any(|i| on_cancel.get(i).is_some()) {
                let _ = writeln!(oc_def, "  %ctx = getelementptr i8, ptr %fr, i32 {ctx_off}");
                for i in (0..tasks.len()).rev() {
                    if on_cancel.get(i).is_some() {
                        let _ = writeln!(oc_def, "  call void @__slime_srun_cancel_{}_{i}(ptr %ctx)", intr_fid.0);
                    }
                }
            }
            oc_def.push_str("  ret void\n}\n\n");
            extra_defs.push(oc_def);
            let sr_slot = *next_lock_slot;
            *next_lock_slot += 1;
            let _ = writeln!(
                em.out,
                "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {sr_slot}, ptr @__slime_tlabel, ptr @{oc_sym}, ptr %__slime_frame)"
            );
            let _ = writeln!(em.out, "  br label %{try_lbl}");
            let _ = writeln!(em.out, "{try_lbl}:");
            let ssp = em.next_tmp();
            let s1 = em.next_tmp();
            let tid = em.next_tmp();
            let tt = em.next_tmp();
            let tm = em.next_tmp();
            let jst = em.next_tmp();
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {ssp} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
            let _ = writeln!(em.out, "  {s1} = load ptr, ptr {ssp}, align 8");
            let _ = writeln!(em.out, "  {tid} = load i64, ptr %__slime_task, align 8");
            let _ = writeln!(em.out, "  {tt} = alloca i64, align 8");
            let _ = writeln!(em.out, "  {tm} = alloca ptr, align 8");
            let _ = writeln!(em.out, "  {jst} = call i32 @slime_task_scope_poll_join(ptr {s1}, i64 {tid}, ptr {tt}, ptr {tm})");
            let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {jst}, -1");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{chk_oom}");
            let _ = writeln!(em.out, "{park_lbl}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{chk_oom}:");
            let is_oom = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {jst}, -4");
            let _ = writeln!(em.out, "  br i1 {is_oom}, label %{oom_lbl}, label %{fin_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{fin_lbl}:");
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {sr_slot})");
            let _ = writeln!(em.out, "  call void @slime_task_scope_destroy(ptr {s1})");
            let rctx = em.next_tmp();
            let rtp = em.next_tmp();
            let crc = em.next_tmp();
            let fail = em.next_tmp();
            let rc = em.next_tmp();
            let bad = em.next_tmp();
            let _ = writeln!(em.out, "  {rctx} = getelementptr i8, ptr %__slime_frame, i32 {ctx_off}");
            let _ = writeln!(em.out, "  {rtp} = getelementptr i8, ptr {rctx}, i64 8");
            let _ = writeln!(em.out, "  {crc} = load i32, ptr {rtp}, align 4");
            let _ = writeln!(em.out, "  {fail} = icmp ne i32 {crc}, 0");
            let _ = writeln!(em.out, "  {rc} = select i1 {fail}, i32 {crc}, i32 {jst}");
            let _ = writeln!(em.out, "  {bad} = icmp ne i32 {rc}, 0");
            let _ = writeln!(em.out, "  br i1 {bad}, label %{unw_lbl}, label %{out_lbl}");
            let _ = writeln!(em.out, "{unw_lbl}:");
            for i in (0..tasks.len()).rev() {
                if on_cancel.get(i).is_some() {
                    let _ = writeln!(em.out, "  call void @__slime_srun_cancel_{}_{i}(ptr {rctx})", intr_fid.0);
                }
            }
            let _ = writeln!(em.out, "  br label %{out_lbl}");
            let _ = writeln!(em.out, "{out_lbl}:");
            emit_store_dst(em, dst, &rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::IndirectCall(_) => {
            return Err(CodegenError::new("non-pollable suspend kind reached native coro lowering"));
        }
    }
    Ok(())
}
