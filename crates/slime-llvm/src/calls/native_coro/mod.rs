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

mod helpers;
mod suspend;

pub(crate) use self::helpers::{emit_native_coro_decls, emit_native_coro_helpers};
use self::suspend::emit_suspend_call;

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use slime_mir::{BlockId, FuncId, Function, LocalId, Module, Place, Terminator, TrapCode, Type};

use crate::emit::{
    llvm_type, llvm_type_size_align, shaped_storage_layout, shaped_storage_type,
    task_failure::Workers, wasm_coro::{CoroPlan, FrameLayout},
    CodegenError, CodegenOptions, CoroMode, FnEmitter, SoaLayouts, Target, TrapMsgs,
};

pub(super) const TFRAME_OFF_CANCELLED: u32 = 12;
pub(super) const TFRAME_OFF_BYTES: u32 = 16;
pub(super) const FRAME_OFF_CHILD_STEP: u32 = 8;
pub(super) const FRAME_OFF_STATE: u32 = 16;
pub(super) const LOCK_HDR_BYTES_NATIVE: u32 = 48;
pub(super) const CANCEL_SLOT_FREE_CHILDREN: i32 = -65536;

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
    let mut drop_arms: Vec<(u32, BlockId, Vec<LocalId>)> = Vec::new();
    let mut extra_defs: Vec<String> = Vec::new();
    let mut next_state: u32 = 1;
    let mut next_lock_slot: i32 = 1;
    let cleanup = workers.cleanup(m, f);
    let fn_frame_drops = plan.frame_drops.get(&f.id);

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
    for (&lid, &off) in &layout.alloc_sz_offsets {
        let slot = format!("%alloc_sz_{}", lid.index());
        let _ = writeln!(em.out, "  {slot} = getelementptr i8, ptr %__slime_frame, i32 {off}");
        em.alloc_bytes[lid.index()] = Some(slot);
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
                let block_drops = fn_frame_drops
                    .and_then(|map| map.get(&block.id))
                    .map(Vec::as_slice);
                emit_suspend_call(
                    &mut em,
                    plan,
                    layout,
                    workers,
                    kind,
                    args,
                    dst.as_ref(),
                    block.id,
                    block_drops,
                    next.0,
                    &mut next_state,
                    &mut next_lock_slot,
                    &mut dispatch_arms,
                    &mut drop_arms,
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
    let drop_def: Option<String> = if fn_frame_drops.is_some() {
        let mut drop_allocs = String::new();
        for l in &f.locals {
            if let Some(&off) = layout.local_offsets.get(&l.id) {
                let _ = writeln!(drop_allocs, "  %l{} = getelementptr i8, ptr %__slime_frame, i32 {off}", l.id.0);
            }
        }
        // Reset non-frame alloc_bytes so drop_def never references poll-body stack allocas.
        em.alloc_bytes.fill(None);
        for (&lid, &off) in &layout.alloc_sz_offsets {
            let slot = format!("%alloc_sz_{}", lid.index());
            let _ = writeln!(drop_allocs, "  {slot} = getelementptr i8, ptr %__slime_frame, i32 {off}");
            em.alloc_bytes[lid.index()] = Some(slot);
        }
        let mut drop_body = String::new();
        // `__slime_ncoro_drop_<fid>` returns `void` and takes no `%worker_failed`
        // or `%__slime_task`, so drop glue must emit direct traps rather than
        // coroutine/worker `ret i32 0` returns.
        let saved_coro = em.coro_mode.take();
        let saved_worker = em.worker.take();
        for (sid, bid, locals) in &drop_arms {
            em.cur_block = Some(bid.0);
            let _ = writeln!(em.out, "d{sid}:");
            em.emit_call_failure_drops(locals)?;
            let _ = writeln!(em.out, "  br label %done");
        }
        em.coro_mode = saved_coro;
        em.worker = saved_worker;
        drop_body.push_str(&std::mem::take(&mut em.out));
        let drop_scratch = std::mem::take(&mut em.scratch);
        let mut d = String::new();
        let _ = writeln!(d, "define internal void @__slime_ncoro_drop_{}(ptr %__slime_frame) nounwind #{attr_group} {{", f.id.0);
        let _ = writeln!(d, "entry:");
        d.push_str(&drop_scratch);
        d.push_str(&drop_allocs);
        let _ = writeln!(d, "  %stp = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_STATE}");
        let _ = writeln!(d, "  %st = load i32, ptr %stp, align 4");
        let _ = writeln!(d, "  store i32 0, ptr %stp, align 4");
        let _ = writeln!(d, "  switch i32 %st, label %done [");
        for (sid, _, _) in &drop_arms {
            let _ = writeln!(d, "    i32 {sid}, label %d{sid}");
        }
        let _ = writeln!(d, "  ]");
        d.push_str(&drop_body);
        let _ = writeln!(d, "done:");
        let _ = writeln!(d, "  ret void");
        let _ = writeln!(d, "}}\n");
        Some(d)
    } else {
        None
    };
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
    if let Some(d) = drop_def {
        out.push_str(&d);
    }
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

pub(super) fn emit_load_tid_and_cancelled(em: &mut FnEmitter<'_>) -> (String, String) {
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
pub(super) fn emit_deadline_now_from(em: &mut FnEmitter<'_>, pred_lbl: &str, dl: &str) -> (String, String) {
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

pub(super) fn emit_park(em: &mut FnEmitter<'_>, sid: u32) {
    let stp = em.next_tmp();
    let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_STATE}");
    let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
    let _ = writeln!(em.out, "  ret i32 1");
}

pub(super) fn emit_store_dst(em: &mut FnEmitter<'_>, dst: Option<&Place>, val: &str) -> Result<(), CodegenError> {
    if let Some(d) = dst {
        let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
        em.store_place(d, &dp, &dt, val);
        em.finish_writes(false);
    }
    Ok(())
}

pub(super) fn emit_fail_cleanup_and_ret(
    em: &mut FnEmitter<'_>,
    drops: Option<&[LocalId]>,
    ret_code: u32,
) -> Result<(), CodegenError> {
    let stp = em.next_tmp();
    let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 {FRAME_OFF_STATE}");
    let _ = writeln!(em.out, "  store i32 0, ptr {stp}, align 4");
    if let Some(d) = drops {
        em.emit_call_failure_drops(d)?;
    }
    let _ = writeln!(em.out, "  ret i32 {ret_code}");
    Ok(())
}

pub(super) fn emit_lock_try_poll(
    em: &mut FnEmitter<'_>,
    blk_off: u32,
    sid: u32,
    drops: Option<&[LocalId]>,
    try_lbl: &str,
    ok_lbl: &str,
) -> Result<(), CodegenError> {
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
    emit_fail_cleanup_and_ret(em, drops, 3)?;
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
    emit_fail_cleanup_and_ret(em, drops, 0)?;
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
    emit_fail_cleanup_and_ret(em, drops, 0)?;
    let _ = writeln!(em.out, "{ok_lbl}:");
    let _ = writeln!(em.out, "  store atomic i64 {tid}, ptr {tp} release, align 8");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_child_drive_native(
    em: &mut FnEmitter<'_>,
    layout: &FrameLayout,
    ret_ty: &Type,
    lock_cleanup: Option<(u32, i32)>,
    dst: Option<&Place>,
    block_id: BlockId,
    drops: Option<&[LocalId]>,
    next_bb: u32,
    next_state: &mut u32,
    dispatch_arms: &mut Vec<(u32, String)>,
    drop_arms: &mut Vec<(u32, BlockId, Vec<LocalId>)>,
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
    if let Some(d) = drops {
        drop_arms.push((sid, block_id, d.to_vec()));
    }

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
    let fail_drops = drops
        .map(<[_]>::to_vec)
        .or_else(|| em.worker.and_then(|w| w.drops(em.cur_block)).map(<[_]>::to_vec));
    emit_fail_cleanup_and_ret(em, fail_drops.as_deref(), 3)?;
    let _ = writeln!(em.out, "{chk_trap}:");
    let tc = em.next_tmp();
    let is_tc = em.next_tmp();
    let _ = writeln!(em.out, "  {tc} = load i32, ptr %worker_failed, align 4");
    let _ = writeln!(em.out, "  {is_tc} = icmp ne i32 {tc}, 0");
    let _ = writeln!(em.out, "  br i1 {is_tc}, label %{trap_lbl}, label %{ok_lbl}");
    let _ = writeln!(em.out, "{trap_lbl}:");
    release_lock(em, true);
    emit_fail_cleanup_and_ret(em, fail_drops.as_deref(), 0)?;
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
