//! Declarations, shared C-callable helper IR, and task entry wrappers for native coroutines (`S04`).

use std::fmt::Write as _;

use slime_mir::{FuncId, MirIntrinsic, Module};

use crate::emit::wasm_coro::CoroPlan;

use super::{CANCEL_SLOT_FREE_CHILDREN, FRAME_OFF_CHILD_STEP, FRAME_OFF_STATE, TFRAME_OFF_BYTES};

pub(crate) fn emit_native_coro_decls(
    out: &mut String,
    plan: &CoroPlan,
    already_declared_now: bool,
) {
    if plan.native_roots.is_empty() {
        return;
    }
    let _ = writeln!(out, "declare void @slime_frame_set_step_on_cancel(ptr, i1)");
    if (plan.uses_chan_recv_wait || plan.uses_chan_send_wait || plan.uses_chan_select || plan.uses_net_wait)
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
    if plan.uses_chan_select || plan.uses_net_wait {
        let _ = writeln!(
            out,
            "declare i32 @slime_chan_poll_select(ptr, i64, i64, i1, i64, i64, i1)"
        );
        let _ = writeln!(out, "declare void @slime_chan_select_disarm(ptr, i64, i64)");
    }
    if plan.uses_net_wait {
        let _ = writeln!(out, "declare i32 @slime_task_poll_fds(i64, ptr, ptr, ptr, i64, i64)");
        let _ = writeln!(out, "declare void @slime_task_poll_fds_cancel(i64)");
        let _ = writeln!(out, "declare i32 @slime_cap_net_wait_probe(i64, ptr, i64, ptr, ptr, ptr, i64, ptr, ptr, ptr, i64, ptr, ptr) nounwind");
    }
    if plan.uses_task_spawn {
        let _ = writeln!(out, "declare i32 @slime_task_scope_poll_spawn(ptr, i64, i32, ptr, ptr, ptr, ptr, i1, ptr)");
    }
    if plan.uses_scope_join || plan.uses_task_scope_run {
        let _ = writeln!(out, "declare i32 @slime_task_scope_poll_join(ptr, i64, ptr, ptr)");
    }
    if plan.uses_lock_poll {
        let _ = writeln!(out, "declare i1 @slime_lock_poll_acquire(ptr, i64)");
    }
    if plan.uses_lock_with_coro || plan.uses_chan_select || plan.uses_net_wait || plan.uses_scope_join || plan.uses_task_scope_run {
        let _ = writeln!(out, "declare i1 @slime_frame_disarm_on_cancel(ptr, i32)");
    }
}

pub(crate) fn emit_native_coro_helpers(out: &mut String, m: &Module, plan: &CoroPlan) {
    if plan.native_roots.is_empty() {
        return;
    }
    if !plan.frame_drops.is_empty() {
        let _ = writeln!(
            out,
            "define internal void @__slime_ncoro_drop_frame(ptr %fr, ptr %step) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        for &fid in plan.frame_drops.keys() {
            let _ = writeln!(out, "  %m{} = icmp eq ptr %step, @__slime_ncoro_{}", fid.0, fid.0);
            let _ = writeln!(out, "  br i1 %m{}, label %d{}, label %n{}", fid.0, fid.0, fid.0);
            let _ = writeln!(out, "d{}:", fid.0);
            let _ = writeln!(out, "  call void @__slime_ncoro_drop_{}(ptr %fr)", fid.0);
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "n{}:", fid.0);
        }
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}\n");
    }
    if !plan.needs_child_free.is_empty() {
        let has_drops = !plan.frame_drops.is_empty();
        let _ = writeln!(
            out,
            "define internal void @__slime_ncoro_free_children(ptr %tframe, i32 %slot, ptr %root_step) nounwind #0 {{"
        );
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %bp = getelementptr i8, ptr %tframe, i32 {TFRAME_OFF_BYTES}");
        let _ = writeln!(out, "  %root = load ptr, ptr %bp, align 8");
        let _ = writeln!(out, "  %rn = icmp eq ptr %root, null");
        let _ = writeln!(out, "  br i1 %rn, label %done, label %first");
        let _ = writeln!(out, "first:");
        let _ = writeln!(out, "  %c0 = load ptr, ptr %root, align 8");
        let _ = writeln!(out, "  store ptr null, ptr %root, align 8");
        if has_drops {
            let _ = writeln!(out, "  %s0p = getelementptr i8, ptr %root, i32 {FRAME_OFF_CHILD_STEP}");
            let _ = writeln!(out, "  %s0 = load ptr, ptr %s0p, align 8");
            let _ = writeln!(out, "  store ptr null, ptr %s0p, align 8");
            let _ = writeln!(out, "  call void @__slime_ncoro_drop_frame(ptr %root, ptr %root_step)");
        }
        let _ = writeln!(out, "  br label %loop");
        let _ = writeln!(out, "loop:");
        let _ = writeln!(out, "  %cur = phi ptr [ %c0, %first ], [ %nxt, %step ]");
        if has_drops {
            let _ = writeln!(out, "  %cstep = phi ptr [ %s0, %first ], [ %snxt, %step ]");
        }
        let _ = writeln!(out, "  %end = icmp eq ptr %cur, null");
        let _ = writeln!(out, "  br i1 %end, label %done, label %step");
        let _ = writeln!(out, "step:");
        let _ = writeln!(out, "  %nxt = load ptr, ptr %cur, align 8");
        if has_drops {
            let _ = writeln!(out, "  %snxt_p = getelementptr i8, ptr %cur, i32 {FRAME_OFF_CHILD_STEP}");
            let _ = writeln!(out, "  %snxt = load ptr, ptr %snxt_p, align 8");
            let _ = writeln!(out, "  call void @__slime_ncoro_drop_frame(ptr %cur, ptr %cstep)");
        }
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
    if plan.uses_net_wait {
        out.push_str(
            r#"define internal void @__slime_nwait_oc(ptr %tframe, i32 %slot, ptr %sel_blk) nounwind #0 {
  %tid = load i64, ptr %tframe, align 8
  %np = getelementptr i8, ptr %sel_blk, i64 8
  %n = load i64, ptr %np, align 8
  %has_ch = icmp ne i64 %n, 0
  br i1 %has_ch, label %dc, label %df
dc:
  call void @slime_chan_select_disarm(ptr %sel_blk, i64 %n, i64 %tid)
  br label %df
df:
  call void @slime_task_poll_fds_cancel(i64 %tid)
  ret void
}

define internal i32 @__slime_nwait_poll(i64 %tid, i1 %cn, i64 %lst, ptr %conns_p, i64 %conns_len, ptr %sel_blk, i64 %dl, ptr %out_stream, ptr %rbuf, ptr %rcnt_p, ptr %out_msg, ptr %out_kind) nounwind #0 {
entry:
  %np = getelementptr i8, ptr %sel_blk, i64 8
  %need = add i64 %conns_len, 1
  %stk_fds = alloca [128 x i32], align 4
  %stk_evs = alloca [128 x i16], align 2
  %stk_revs = alloca [128 x i16], align 2
  %use_hp = icmp ugt i64 %need, 128
  br i1 %use_hp, label %alloc_hp, label %ready_buf
alloc_hp:
  %fb = mul i64 %need, 4
  %eb = mul i64 %need, 2
  %h_fds = call ptr @malloc(i64 %fb)
  %h_evs = call ptr @malloc(i64 %eb)
  %h_revs = call ptr @malloc(i64 %eb)
  %ok1 = icmp ne ptr %h_fds, null
  %ok2 = icmp ne ptr %h_evs, null
  %ok3 = icmp ne ptr %h_revs, null
  %ok12 = and i1 %ok1, %ok2
  %ok_all = and i1 %ok12, %ok3
  br i1 %ok_all, label %ready_buf, label %oom_hp
oom_hp:
  call void @free(ptr %h_fds)
  call void @free(ptr %h_evs)
  call void @free(ptr %h_revs)
  call void @slime_task_poll_fds_cancel(i64 %tid)
  %no_oom = load i64, ptr %np, align 8
  %hc_oom = icmp ne i64 %no_oom, 0
  br i1 %hc_oom, label %oom_dc, label %oom_ret
oom_dc:
  call void @slime_chan_select_disarm(ptr %sel_blk, i64 %no_oom, i64 %tid)
  br label %oom_ret
oom_ret:
  ret i32 -4
ready_buf:
  %fds = phi ptr [ %stk_fds, %entry ], [ %h_fds, %alloc_hp ]
  %evs = phi ptr [ %stk_evs, %entry ], [ %h_evs, %alloc_hp ]
  %revs = phi ptr [ %stk_revs, %entry ], [ %h_revs, %alloc_hp ]
  %fd_cnt_p = alloca i64, align 8
  %rdy_p = alloca i32, align 4
  br i1 %cn, label %disarm_cancel, label %loop
loop:
  %nch = load i64, ptr %np, align 8
  %ch_on = icmp ne i64 %nch, 0
  br i1 %ch_on, label %chk_ch, label %probe_net
chk_ch:
  %crc = call i32 @slime_chan_poll_select(ptr %sel_blk, i64 1, i64 %tid, i1 false, i64 0, i64 0, i1 %cn)
  switch i32 %crc, label %probe_net [
    i32 0, label %ch_rdy
    i32 -1, label %ch_close
    i32 -3, label %disarm_cancel
    i32 -4, label %disarm_oom
  ]
ch_rdy:
  %chp = load ptr, ptr %sel_blk, align 8
  %rv = call i32 @slime_chan_recv_state(ptr %chp, ptr %out_msg)
  %got = icmp eq i32 %rv, 1
  br i1 %got, label %ret_msg, label %ch_miss
ch_miss:
  %cl = icmp eq i32 %rv, -1
  br i1 %cl, label %ch_close, label %loop
ch_close:
  store i64 0, ptr %np, align 8
  br label %probe_net
ret_msg:
  store i32 2, ptr %out_kind, align 4
  br label %disarm_ret0
probe_net:
  %prc_net = call i32 @slime_cap_net_wait_probe(i64 %lst, ptr %conns_p, i64 %conns_len, ptr %out_kind, ptr %out_stream, ptr %rbuf, i64 %conns_len, ptr %rcnt_p, ptr %fds, ptr %evs, i64 %need, ptr %fd_cnt_p, ptr %rdy_p)
  %is_perm = icmp eq i32 %prc_net, 3
  br i1 %is_perm, label %disarm_perm, label %chk_stale
chk_stale:
  %is_stale = icmp eq i32 %prc_net, 16
  br i1 %is_stale, label %disarm_stale, label %chk_closed
chk_closed:
  %is_cl = icmp eq i32 %prc_net, 15
  br i1 %is_cl, label %ret_to, label %chk_rdy
chk_rdy:
  %rf = load i32, ptr %rdy_p, align 4
  %has_rdy = icmp ne i32 %rf, 0
  br i1 %has_rdy, label %disarm_ret0, label %chk_dl
chk_dl:
  %dl_z = icmp eq i64 %dl, 0
  br i1 %dl_z, label %ret_to, label %chk_dl_fin
chk_dl_fin:
  %has_dl = icmp ne i64 %dl, -1
  br i1 %has_dl, label %chk_now, label %chk_empty
chk_now:
  %now = call i64 @slime_monotonic_now_ns()
  %exp = icmp uge i64 %now, %dl
  br i1 %exp, label %ret_to, label %chk_empty
chk_empty:
  %fc = load i64, ptr %fd_cnt_p, align 8
  %fc0 = icmp eq i64 %fc, 0
  %nc2 = load i64, ptr %np, align 8
  %nc0 = icmp eq i64 %nc2, 0
  %lst0 = icmp eq i64 %lst, 0
  %has_c = icmp ne i64 %conns_len, 0
  %e1 = and i1 %fc0, %nc0
  %e2 = and i1 %lst0, %has_c
  %all_dead = and i1 %e1, %e2
  br i1 %all_dead, label %ret_to, label %do_poll_fds
do_poll_fds:
  %wrc = call i32 @slime_task_poll_fds(i64 %tid, ptr %fds, ptr %evs, ptr %revs, i64 %fc, i64 %dl)
  switch i32 %wrc, label %ret_to [
    i32 -5, label %post_reprobe
    i32 0, label %loop
    i32 -3, label %reprobe_once
  ]
post_reprobe:
  %prc2 = call i32 @slime_cap_net_wait_probe(i64 %lst, ptr %conns_p, i64 %conns_len, ptr %out_kind, ptr %out_stream, ptr %rbuf, i64 %conns_len, ptr %rcnt_p, ptr null, ptr null, i64 0, ptr null, ptr %rdy_p)
  %p2 = icmp eq i32 %prc2, 3
  br i1 %p2, label %disarm_perm, label %chk_s2
chk_s2:
  %s2 = icmp eq i32 %prc2, 16
  br i1 %s2, label %disarm_stale, label %chk_c2
chk_c2:
  %c2 = icmp eq i32 %prc2, 15
  br i1 %c2, label %ret_to, label %chk_r2
chk_r2:
  %rf2 = load i32, ptr %rdy_p, align 4
  %hr2 = icmp ne i32 %rf2, 0
  br i1 %hr2, label %disarm_ret0, label %ret_pending
reprobe_once:
  %prc3 = call i32 @slime_cap_net_wait_probe(i64 %lst, ptr %conns_p, i64 %conns_len, ptr %out_kind, ptr %out_stream, ptr %rbuf, i64 %conns_len, ptr %rcnt_p, ptr null, ptr null, i64 0, ptr null, ptr %rdy_p)
  %p3 = icmp eq i32 %prc3, 3
  br i1 %p3, label %disarm_perm, label %chk_s3
chk_s3:
  %s3 = icmp eq i32 %prc3, 16
  br i1 %s3, label %disarm_stale, label %chk_r3
chk_r3:
  %rf3 = load i32, ptr %rdy_p, align 4
  %hr3 = icmp ne i32 %rf3, 0
  br i1 %hr3, label %disarm_ret0, label %ret_to
ret_to:
  store i32 3, ptr %out_kind, align 4
  br label %disarm_ret0
disarm_ret0:
  br label %disarm_common
disarm_cancel:
  br label %disarm_common
disarm_oom:
  br label %disarm_common
disarm_perm:
  br label %disarm_common
disarm_stale:
  br label %disarm_common
ret_pending:
  br label %cleanup
disarm_common:
  %res_dc = phi i32 [ 0, %disarm_ret0 ], [ 3, %disarm_cancel ], [ -4, %disarm_oom ], [ 14, %disarm_perm ], [ 4, %disarm_stale ]
  call void @slime_task_poll_fds_cancel(i64 %tid)
  %nd = load i64, ptr %np, align 8
  %hd = icmp ne i64 %nd, 0
  br i1 %hd, label %do_dc, label %cleanup
do_dc:
  call void @slime_chan_select_disarm(ptr %sel_blk, i64 %nd, i64 %tid)
  br label %cleanup
cleanup:
  %rv_out = phi i32 [ -5, %ret_pending ], [ %res_dc, %disarm_common ], [ %res_dc, %do_dc ]
  br i1 %use_hp, label %free_hp, label %exit
free_hp:
  call void @free(ptr %fds)
  call void @free(ptr %evs)
  call void @free(ptr %revs)
  br label %exit
exit:
  ret i32 %rv_out
}

"#,
        );
    }
    if plan.uses_scope_join {
        out.push_str(
            "define internal void @__slime_njoin_oc(ptr %tframe, i32 %slot, ptr %sc) nounwind #0 {\n\
             \x20 call void @slime_task_scope_destroy(ptr %sc)\n\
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
    } else {
        let _ = writeln!(out, "  call void @slime_frame_set_step_on_cancel(ptr %tframe, i1 true)");
    }
    if plan.needs_child_free.contains(&task_fn) {
        let _ = writeln!(
            out,
            "  call i1 @slime_frame_register_on_cancel(ptr %tframe, i32 {CANCEL_SLOT_FREE_CHILDREN}, ptr @__slime_tlabel, ptr @__slime_ncoro_free_children, ptr @__slime_ncoro_{})",
            task_fn.0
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
