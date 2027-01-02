//! Per-intrinsic suspend/resume IR emission for native coroutines (`S04`).

use std::fmt::Write as _;

use slime_mir::{align_up, BlockId, LocalId, Operand, Place, TrapCode, Type};

use crate::emit::{
    llvm_type, llvm_type_size_align,
    task_failure::Workers,
    wasm_coro::{CoroPlan, FrameLayout, SuspendKind, NATIVE_FRAME_HDR_BYTES},
    CodegenError, FnEmitter, Target,
};

use super::{
    emit_child_drive_native, emit_deadline_now_from, emit_fail_cleanup_and_ret,
    emit_load_tid_and_cancelled, emit_lock_try_poll, emit_park, emit_store_dst,
    FRAME_OFF_CHILD_STEP, LOCK_HDR_BYTES_NATIVE,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_suspend_call(
    em: &mut FnEmitter<'_>,
    plan: &CoroPlan,
    layout: &FrameLayout,
    workers: &Workers,
    kind: SuspendKind,
    args: &[Operand],
    dst: Option<&Place>,
    block_id: BlockId,
    drops: Option<&[LocalId]>,
    next_bb: u32,
    next_state: &mut u32,
    next_lock_slot: &mut i32,
    dispatch_arms: &mut Vec<(u32, String)>,
    drop_arms: &mut Vec<(u32, BlockId, Vec<LocalId>)>,
    extra_defs: &mut Vec<String>,
) -> Result<(), CodegenError> {
    let mut alloc_state = |lbl: String, arms: &mut Vec<(u32, String)>, darms: &mut Vec<(u32, BlockId, Vec<LocalId>)>| -> u32 {
        let id = *next_state;
        *next_state += 1;
        arms.push((id, lbl));
        if let Some(d) = drops {
            darms.push((id, block_id, d.to_vec()));
        }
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
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);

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
            emit_fail_cleanup_and_ret(em, drops, 0)?;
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
            let sid = alloc_state(res_lbl.clone(), dispatch_arms, drop_arms);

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
            emit_fail_cleanup_and_ret(em, drops, 0)?;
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
            emit_fail_cleanup_and_ret(em, drops, 3)?;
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
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
            emit_lock_try_poll(em, blk_off, sid, drops, &try_lbl, &ok_lbl)?;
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
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
            emit_lock_try_poll(em, blk_off, sid, drops, &try_lbl, &run_lbl)?;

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
                for &off in cb_layout.alloc_sz_offsets.values() {
                    let szp = em.next_tmp();
                    let _ = writeln!(em.out, "  {szp} = getelementptr i8, ptr {cfr}, i32 {off}");
                    let _ = writeln!(em.out, "  store i64 0, ptr {szp}, align 8");
                }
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
                    block_id,
                    drops,
                    next_bb,
                    next_state,
                    dispatch_arms,
                    drop_arms,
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
                    emit_fail_cleanup_and_ret(em, drops, 0)?;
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
            for &off in clayout.alloc_sz_offsets.values() {
                let szp = em.next_tmp();
                let _ = writeln!(em.out, "  {szp} = getelementptr i8, ptr {cfr}, i32 {off}");
                let _ = writeln!(em.out, "  store i64 0, ptr {szp}, align 8");
            }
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
                block_id,
                drops,
                next_bb,
                next_state,
                dispatch_arms,
                drop_arms,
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
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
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
            emit_fail_cleanup_and_ret(em, drops, 0)?;
            let _ = writeln!(em.out, "{res_lbl}:");
            emit_store_dst(em, dst, &rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::NetWait { ready_etid } => {
            let (lst_v, _) = em.eval_operand(&args[0])?;
            let (conns_ptr, _) = em.eval_operand(&args[1])?;
            let (ch_i64, _) = em.eval_operand(&args[2])?;
            let (dl_i64, _) = em.eval_operand(&args[3])?;
            let (out_stream, _) = em.eval_operand(&args[4])?;
            let (out_ready, _) = em.eval_operand(&args[5])?;
            let (out_msg, _) = em.eval_operand(&args[6])?;
            let ch_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let cnt_off = layout.wait_out_off.ok_or_else(|| CodegenError::new("missing wait_out slot"))?;
            let dl_off = layout.wait_dl_off.ok_or_else(|| CodegenError::new("missing wait_dl slot"))?;
            let sel_blk = em.next_tmp();
            let ch_p = em.next_tmp();
            let has_ch = em.next_tmp();
            let ch_n = em.next_tmp();
            let cnt_slot = em.next_tmp();
            let dl_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {sel_blk} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  {ch_p} = inttoptr i64 {ch_i64} to ptr");
            let _ = writeln!(em.out, "  store ptr {ch_p}, ptr {sel_blk}, align 8");
            let _ = writeln!(em.out, "  {has_ch} = icmp ne ptr {ch_p}, null");
            let _ = writeln!(em.out, "  {ch_n} = zext i1 {has_ch} to i64");
            let _ = writeln!(em.out, "  {cnt_slot} = getelementptr i8, ptr %__slime_frame, i32 {cnt_off}");
            let _ = writeln!(em.out, "  store i64 {ch_n}, ptr {cnt_slot}, align 8");
            let _ = writeln!(em.out, "  {dl_slot} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  store i64 {dl_i64}, ptr {dl_slot}, align 8");
            let nw_slot = *next_lock_slot;
            *next_lock_slot += 1;
            let _ = writeln!(
                em.out,
                "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {nw_slot}, ptr @__slime_tlabel, ptr @__slime_nwait_oc, ptr {sel_blk})"
            );
            let try_lbl = em.next_lbl("nw_try");
            let alloc_rb = em.next_lbl("nw_alloc_rb");
            let have_rb = em.next_lbl("nw_have_rb");
            let park_lbl = em.next_lbl("nw_park");
            let fin_lbl = em.next_lbl("nw_fin");
            let cn_lbl = em.next_lbl("nw_cn");
            let oom_lbl = em.next_lbl("nw_oom");
            let fill_res = em.next_lbl("nw_fres");
            let fill_loop = em.next_lbl("nw_floop");
            let free_lbl = em.next_lbl("nw_free");
            let hp_free = em.next_lbl("nw_hpfree");
            let done_lbl = em.next_lbl("nw_done");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
            let _ = writeln!(em.out, "  br label %{try_lbl}");
            let _ = writeln!(em.out, "{try_lbl}:");
            // Re-evaluate live frame-backed operands on resume.
            let (lst_r, _) = em.eval_operand(&args[0])?;
            let (cp_r, cp_ty) = em.eval_operand(&args[1])?;
            let (os_r, _) = em.eval_operand(&args[4])?;
            let (or_r, _) = em.eval_operand(&args[5])?;
            let (om_r, _) = em.eval_operand(&args[6])?;
            let conns_is_buf = matches!(
                &cp_ty,
                Type::Ref { inner, .. } if matches!(
                    inner.as_ref(),
                    Type::Table(id) if em.m.table_types[id.index()].buffer.is_some()
                )
            );
            let sb = em.next_tmp();
            let ds = em.next_tmp();
            let dl = em.next_tmp();
            let cdata = em.next_tmp();
            let clen_p = em.next_tmp();
            let clen32 = em.next_tmp();
            let clen = em.next_tmp();
            let stk_rb = em.next_tmp();
            let use_hp = em.next_tmp();
            let _ = writeln!(em.out, "  {sb} = getelementptr i8, ptr %__slime_frame, i32 {ch_off}");
            let _ = writeln!(em.out, "  {ds} = getelementptr i8, ptr %__slime_frame, i32 {dl_off}");
            let _ = writeln!(em.out, "  {dl} = load i64, ptr {ds}, align 8");
            let rb_pred = if conns_is_buf {
                let _ = writeln!(em.out, "  {cdata} = load ptr, ptr {cp_r}, align 8");
                let _ = writeln!(em.out, "  {clen_p} = getelementptr %slime.Buffer, ptr {cp_r}, i32 0, i32 1");
                try_lbl.clone()
            } else {
                let cols = em.next_tmp();
                let cols_ok = em.next_tmp();
                let load_c0 = em.next_lbl("nw_c0");
                let have_c0 = em.next_lbl("nw_hc0");
                let c0_val = em.next_tmp();
                let _ = writeln!(em.out, "  {cols} = load ptr, ptr {cp_r}, align 8");
                let _ = writeln!(em.out, "  {cols_ok} = icmp ne ptr {cols}, null");
                let _ = writeln!(em.out, "  br i1 {cols_ok}, label %{load_c0}, label %{have_c0}");
                let _ = writeln!(em.out, "{load_c0}:");
                let _ = writeln!(em.out, "  {c0_val} = load ptr, ptr {cols}, align 8");
                let _ = writeln!(em.out, "  br label %{have_c0}");
                let _ = writeln!(em.out, "{have_c0}:");
                let _ = writeln!(em.out, "  {cdata} = phi ptr [ null, %{try_lbl} ], [ {c0_val}, %{load_c0} ]");
                let _ = writeln!(em.out, "  {clen_p} = getelementptr %slime.Table, ptr {cp_r}, i32 0, i32 1");
                have_c0
            };
            let _ = writeln!(em.out, "  {clen32} = load i32, ptr {clen_p}, align 4");
            let _ = writeln!(em.out, "  {clen} = zext i32 {clen32} to i64");
            let _ = writeln!(em.out, "  {stk_rb} = alloca [128 x i64], align 8");
            let _ = writeln!(em.out, "  {use_hp} = icmp ugt i64 {clen}, 128");
            let _ = writeln!(em.out, "  br i1 {use_hp}, label %{alloc_rb}, label %{have_rb}");
            let _ = writeln!(em.out, "{alloc_rb}:");
            let rbytes = em.next_tmp();
            let hp_rb = em.next_tmp();
            let rb_null = em.next_tmp();
            let rb_oom = em.next_lbl("nw_rb_oom");
            let _ = writeln!(em.out, "  {rbytes} = mul i64 {clen}, 8");
            let _ = writeln!(em.out, "  {hp_rb} = call ptr @malloc(i64 {rbytes})");
            let _ = writeln!(em.out, "  {rb_null} = icmp eq ptr {hp_rb}, null");
            let _ = writeln!(em.out, "  br i1 {rb_null}, label %{rb_oom}, label %{have_rb}");
            let _ = writeln!(em.out, "{rb_oom}:");
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {nw_slot})");
            let _ = writeln!(em.out, "  call void @__slime_nwait_oc(ptr %__slime_task, i32 {nw_slot}, ptr {sb})");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            emit_fail_cleanup_and_ret(em, drops, 0)?;
            let _ = writeln!(em.out, "{have_rb}:");
            let rbuf = em.next_tmp();
            let rcnt_p = em.next_tmp();
            let kind_p = em.next_tmp();
            let _ = writeln!(em.out, "  {rbuf} = phi ptr [ {stk_rb}, %{rb_pred} ], [ {hp_rb}, %{alloc_rb} ]");
            let _ = writeln!(em.out, "  {rcnt_p} = alloca i64, align 8");
            let _ = writeln!(em.out, "  store i64 0, ptr {rcnt_p}, align 8");
            let _ = writeln!(em.out, "  {kind_p} = alloca i32, align 4");
            let _ = writeln!(em.out, "  store i32 3, ptr {kind_p}, align 4");
            let (tid, cn) = emit_load_tid_and_cancelled(em);
            let st = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {st} = call i32 @__slime_nwait_poll(i64 {tid}, i1 {cn}, i64 {lst_r}, ptr {cdata}, i64 {clen}, ptr {sb}, i64 {dl}, ptr {os_r}, ptr {rbuf}, ptr {rcnt_p}, ptr {om_r}, ptr {kind_p})"
            );
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {st}, -5");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{fin_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let pfree = em.next_lbl("nw_pfree");
            let pret = em.next_lbl("nw_pret");
            let _ = writeln!(em.out, "  br i1 {use_hp}, label %{pfree}, label %{pret}");
            let _ = writeln!(em.out, "{pfree}:");
            let _ = writeln!(em.out, "  call void @free(ptr {rbuf})");
            let _ = writeln!(em.out, "  br label %{pret}");
            let _ = writeln!(em.out, "{pret}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{fin_lbl}:");
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {nw_slot})");
            let is_cn = em.next_tmp();
            let _ = writeln!(em.out, "  {is_cn} = icmp eq i32 {st}, 3");
            let _ = writeln!(em.out, "  br i1 {is_cn}, label %{cn_lbl}, label %{oom_lbl}");
            let _ = writeln!(em.out, "{cn_lbl}:");
            let cfree = em.next_lbl("nw_cfree");
            let cret = em.next_lbl("nw_cret");
            let _ = writeln!(em.out, "  br i1 {use_hp}, label %{cfree}, label %{cret}");
            let _ = writeln!(em.out, "{cfree}:");
            let _ = writeln!(em.out, "  call void @free(ptr {rbuf})");
            let _ = writeln!(em.out, "  br label %{cret}");
            let _ = writeln!(em.out, "{cret}:");
            emit_fail_cleanup_and_ret(em, drops, 3)?;
            let _ = writeln!(em.out, "{oom_lbl}:");
            let is_err = em.next_tmp();
            let err_lbl = em.next_lbl("nw_err");
            let rchk = em.next_lbl("nw_rchk");
            let _ = writeln!(em.out, "  {is_err} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_err}, label %{err_lbl}, label %{rchk}");
            let _ = writeln!(em.out, "{err_lbl}:");
            let efree = em.next_lbl("nw_efree");
            let eret = em.next_lbl("nw_eret");
            let _ = writeln!(em.out, "  br i1 {use_hp}, label %{efree}, label %{eret}");
            let _ = writeln!(em.out, "{efree}:");
            let _ = writeln!(em.out, "  call void @free(ptr {rbuf})");
            let _ = writeln!(em.out, "  br label %{eret}");
            let _ = writeln!(em.out, "{eret}:");
            let is_oom = em.next_tmp();
            let trap_c = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {st}, -4");
            let _ = writeln!(em.out, "  {trap_c} = select i1 {is_oom}, i32 {}, i32 {st}", TrapCode::OutOfMemory as u32);
            let _ = writeln!(em.out, "  store i32 {trap_c}, ptr %worker_failed, align 4");
            emit_fail_cleanup_and_ret(em, drops, 0)?;
            let _ = writeln!(em.out, "{rchk}:");
            let kind = em.next_tmp();
            let is_r = em.next_tmp();
            let rcnt = em.next_tmp();
            let has_a = em.next_tmp();
            let do_fill = em.next_tmp();
            let _ = writeln!(em.out, "  {kind} = load i32, ptr {kind_p}, align 4");
            let _ = writeln!(em.out, "  {is_r} = icmp eq i32 {kind}, 1");
            let _ = writeln!(em.out, "  {rcnt} = load i64, ptr {rcnt_p}, align 8");
            let _ = writeln!(em.out, "  {has_a} = icmp ugt i64 {rcnt}, 0");
            let _ = writeln!(em.out, "  {do_fill} = and i1 {is_r}, {has_a}");
            let _ = writeln!(em.out, "  br i1 {do_fill}, label %{fill_res}, label %{free_lbl}");
            let _ = writeln!(em.out, "{fill_res}:");
            let rcnt32 = em.next_tmp();
            let _ = writeln!(em.out, "  {rcnt32} = trunc i64 {rcnt} to i32");
            let _ = writeln!(em.out, "  call void @__slime_tbl{ready_etid}_reserve(ptr {or_r}, i32 {rcnt32})");
            let _ = writeln!(em.out, "  br label %{fill_loop}");
            let _ = writeln!(em.out, "{fill_loop}:");
            let idx_i = em.next_tmp();
            let next_i = em.next_tmp();
            let ep = em.next_tmp();
            let idx_v = em.next_tmp();
            let ins_h = em.next_tmp();
            let more = em.next_tmp();
            let _ = writeln!(em.out, "  {idx_i} = phi i64 [ 0, %{fill_res} ], [ {next_i}, %{fill_loop} ]");
            let _ = writeln!(em.out, "  {ep} = getelementptr i64, ptr {rbuf}, i64 {idx_i}");
            let _ = writeln!(em.out, "  {idx_v} = load i64, ptr {ep}, align 8");
            let _ = writeln!(em.out, "  {ins_h} = call %slime.Handle @__slime_tbl{ready_etid}_insert(ptr {or_r}, i64 {idx_v})");
            let _ = writeln!(em.out, "  {next_i} = add i64 {idx_i}, 1");
            let _ = writeln!(em.out, "  {more} = icmp ult i64 {next_i}, {rcnt}");
            let _ = writeln!(em.out, "  br i1 {more}, label %{fill_loop}, label %{free_lbl}");
            let _ = writeln!(em.out, "{free_lbl}:");
            let _ = writeln!(em.out, "  br i1 {use_hp}, label %{hp_free}, label %{done_lbl}");
            let _ = writeln!(em.out, "{hp_free}:");
            let _ = writeln!(em.out, "  call void @free(ptr {rbuf})");
            let _ = writeln!(em.out, "  br label %{done_lbl}");
            let _ = writeln!(em.out, "{done_lbl}:");
            emit_store_dst(em, dst, &kind)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
            let _ = (lst_v, conns_ptr, out_stream, out_ready, out_msg);
        }
        SuspendKind::TaskSpawn { intr_fid, task_fn, discard, .. } => {
            let try_lbl = em.next_lbl("nsp_try");
            let park_lbl = em.next_lbl("nsp_park");
            let chk_oom = em.next_lbl("nsp_chk");
            let oom_lbl = em.next_lbl("nsp_oom");
            let done_lbl = em.next_lbl("nsp_done");
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
            let _ = writeln!(em.out, "  br label %{try_lbl}");
            let _ = writeln!(em.out, "{try_lbl}:");
            let (sc_i64, _) = em.eval_operand(&args[0])?;
            let (ctx_i64, _) = em.eval_operand(&args[1])?;
            let sc_p = em.next_tmp();
            let ctx_p = em.next_tmp();
            let tid = em.next_tmp();
            let out_tid = em.next_tmp();
            let rc = em.next_tmp();
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {sc_p} = inttoptr i64 {sc_i64} to ptr");
            let _ = writeln!(em.out, "  {ctx_p} = inttoptr i64 {ctx_i64} to ptr");
            let _ = writeln!(em.out, "  {tid} = load i64, ptr %__slime_task, align 8");
            let _ = writeln!(em.out, "  {out_tid} = alloca i64, align 8");
            let _ = writeln!(em.out, "  store i64 0, ptr {out_tid}, align 8");
            let guard = discard.map_or_else(|| "null".to_string(), |_| format!("@__slime_discard_{}", intr_fid.0));
            let (fb, wrap, use_fib) = match plan.root_frame_bytes(task_fn) {
                Some(b) => (b, format!("@__slime_ntask_wrap_{}", intr_fid.0), "false"),
                None => (0, format!("@__slime_task_wrap_{}", intr_fid.0), "true"),
            };
            let _ = writeln!(
                em.out,
                "  {rc} = call i32 @slime_task_scope_poll_spawn(ptr {sc_p}, i64 {tid}, i32 {fb}, ptr @__slime_tlabel, ptr {wrap}, ptr {ctx_p}, ptr {guard}, i1 {use_fib}, ptr {out_tid})"
            );
            let _ = writeln!(em.out, "  {is_p} = icmp eq i32 {rc}, -1");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{chk_oom}");
            let _ = writeln!(em.out, "{park_lbl}:");
            emit_park(em, sid);
            let _ = writeln!(em.out, "{chk_oom}:");
            let is_oom = em.next_tmp();
            let _ = writeln!(em.out, "  {is_oom} = icmp eq i32 {rc}, -4");
            let _ = writeln!(em.out, "  br i1 {is_oom}, label %{oom_lbl}, label %{done_lbl}");
            let _ = writeln!(em.out, "{oom_lbl}:");
            let _ = writeln!(em.out, "  store i32 {}, ptr %worker_failed, align 4", TrapCode::OutOfMemory as u32);
            emit_fail_cleanup_and_ret(em, drops, 0)?;
            let _ = writeln!(em.out, "{done_lbl}:");
            let spawned = em.next_tmp();
            let _ = writeln!(em.out, "  {spawned} = load i64, ptr {out_tid}, align 8");
            emit_store_dst(em, dst, &spawned)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::TaskScopeJoin => {
            let (sc_i64, _) = em.eval_operand(&args[0])?;
            let sc_off = layout.wait_chan_off.ok_or_else(|| CodegenError::new("missing wait_chan slot"))?;
            let sc_p = em.next_tmp();
            let sc_slot = em.next_tmp();
            let _ = writeln!(em.out, "  {sc_p} = inttoptr i64 {sc_i64} to ptr");
            let _ = writeln!(em.out, "  {sc_slot} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
            let _ = writeln!(em.out, "  store ptr {sc_p}, ptr {sc_slot}, align 8");
            let j_slot = *next_lock_slot;
            *next_lock_slot += 1;
            let _ = writeln!(
                em.out,
                "  call i1 @slime_frame_register_on_cancel(ptr %__slime_task, i32 {j_slot}, ptr @__slime_tlabel, ptr @__slime_njoin_oc, ptr {sc_p})"
            );
            let try1 = em.next_lbl("nj_try1");
            let park1 = em.next_lbl("nj_park1");
            let chk1 = em.next_lbl("nj_chk1");
            let oom_lbl = em.next_lbl("nj_oom");
            let done_lbl = em.next_lbl("nj_done");
            let sid1 = alloc_state(try1.clone(), dispatch_arms, drop_arms);
            let _ = writeln!(em.out, "  br label %{try1}");
            let _ = writeln!(em.out, "{try1}:");
            let ss1 = em.next_tmp();
            let raw1 = em.next_tmp();
            let tid1 = em.next_tmp();
            let tt1 = em.next_tmp();
            let tm1 = em.next_tmp();
            let st1 = em.next_tmp();
            let p1 = em.next_tmp();
            let _ = writeln!(em.out, "  {ss1} = getelementptr i8, ptr %__slime_frame, i32 {sc_off}");
            let _ = writeln!(em.out, "  {raw1} = load ptr, ptr {ss1}, align 8");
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
            emit_fail_cleanup_and_ret(em, drops, 0)?;
            let _ = writeln!(em.out, "{done_lbl}:");
            let _ = writeln!(em.out, "  call i1 @slime_frame_disarm_on_cancel(ptr %__slime_task, i32 {j_slot})");
            let to = em.next_tmp();
            let st_z = em.next_tmp();
            let to_b = em.next_tmp();
            let ret_to = em.next_tmp();
            let out_rc = em.next_tmp();
            let _ = writeln!(em.out, "  {to} = call i64 @slime_task_scope_stat(ptr {raw1}, i64 5)");
            let _ = writeln!(em.out, "  call void @slime_task_scope_destroy(ptr {raw1})");
            let _ = writeln!(em.out, "  {st_z} = icmp eq i32 {st1}, 0");
            let _ = writeln!(em.out, "  {to_b} = icmp ne i64 {to}, 0");
            let _ = writeln!(em.out, "  {ret_to} = and i1 {st_z}, {to_b}");
            let _ = writeln!(em.out, "  {out_rc} = select i1 {ret_to}, i32 3, i32 {st1}");
            emit_store_dst(em, dst, &out_rc)?;
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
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
            let sid = alloc_state(try_lbl.clone(), dispatch_arms, drop_arms);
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
            emit_fail_cleanup_and_ret(em, drops, 0)?;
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
