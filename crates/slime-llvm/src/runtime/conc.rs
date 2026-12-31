//! LLVM IR emission for T12b concurrency intrinsics (`AtomicU64`, `AtomicBool`,
//! bounded MPMC `Chan<T>`, fair ticket `Lock<T>`, structured `TaskScope`, and
//! deterministic binary chunk-tree `ParForReduce`).
//!
//! Emits **0 bytes** when a module uses no T12b concurrency intrinsics. On native
//! targets links against `runtime/slime-rt-tasks/slime_tasks.c` (`-pthread`); on
//! freestanding `wasm32` emits self-contained single-threaded cooperative IR with
//! identical binary chunk-tree reduction order.

use std::fmt::Write as _;

use slime_mir::{Function, MirIntrinsic, Module, Type};

use crate::emit::{abi, llvm_type, llvm_type_size_align, CodegenOptions, Target};

pub(crate) fn module_uses_tasks(m: &Module) -> bool {
    m.functions.iter().any(|f| {
        matches!(
            f.intrinsic,
            Some(
                MirIntrinsic::ChanNew { .. }
                    | MirIntrinsic::ChanNewRendezvous { .. }
                    | MirIntrinsic::ChanSend { .. }
                    | MirIntrinsic::ChanTrySendOwned { .. }
                    | MirIntrinsic::ChanRecv { .. }
                    | MirIntrinsic::ChanTryRecv { .. }
                    | MirIntrinsic::ChanRecvState { .. }
                    | MirIntrinsic::ChanRecvWait { .. }
                    | MirIntrinsic::ChanSelectWait
                    | MirIntrinsic::ChanSendWait { .. }
                    | MirIntrinsic::NetWait { .. }
                    | MirIntrinsic::ChanClose
                    | MirIntrinsic::ChanStat
                    | MirIntrinsic::ChanDrop
                    | MirIntrinsic::LockNew { .. }
                    | MirIntrinsic::LockAcquire
                    | MirIntrinsic::LockRelease
                    | MirIntrinsic::LockWith { .. }
                    | MirIntrinsic::LockDrop
                    | MirIntrinsic::TaskScopeRun { .. }
                    | MirIntrinsic::TaskScopeNew
                    | MirIntrinsic::TaskScopeSetLimit
                    | MirIntrinsic::TaskScopeSetDeadline
                    | MirIntrinsic::TaskScopeCancel
                    | MirIntrinsic::TaskSpawn { .. }
                    | MirIntrinsic::TaskScopeJoin
                    | MirIntrinsic::ParForReduce { .. }
            )
        )
    })
}

pub(crate) fn module_uses_task_deadlines(m: &Module) -> bool {
    m.functions
        .iter()
        .any(|f| matches!(f.intrinsic, Some(MirIntrinsic::TaskScopeSetDeadline)))
}

pub(crate) fn module_uses_conc_alloc(m: &Module) -> bool {
    m.functions.iter().any(|f| {
        matches!(
            f.intrinsic,
            Some(
                MirIntrinsic::AtomicU64New
                    | MirIntrinsic::AtomicBoolNew
                    | MirIntrinsic::ChanNew { .. }
                    | MirIntrinsic::ChanNewRendezvous { .. }
                    | MirIntrinsic::LockNew { .. }
                    | MirIntrinsic::TaskScopeNew
                    | MirIntrinsic::TaskScopeRun { .. }
                    | MirIntrinsic::ParForReduce { .. }
            )
        )
    })
}

pub(crate) fn emit_task_decls(out: &mut String, m: &Module, options: &CodegenOptions) {
    if !module_uses_tasks(m) || options.target != Target::Native {
        return;
    }
    let is_windows = options.native_triple.contains("windows");
    let uses_net_wait = m.functions.iter().any(|f| matches!(f.intrinsic, Some(MirIntrinsic::NetWait { .. })));
    let uses_select = m.functions.iter().any(|f| matches!(f.intrinsic, Some(MirIntrinsic::ChanSelectWait)));
    if uses_net_wait || uses_select {
        out.push_str(
            r#"
declare i32 @slime_chan_wake_fd(ptr)
declare void @slime_chan_wake_arm(ptr)
declare void @slime_chan_wake_disarm(ptr)
"#,
        );
    }
    if uses_net_wait {
        out.push_str("declare i32 @slime_cap_net_wait(i64, ptr, i64, ptr, ptr, ptr, ptr, ptr, i64, ptr, ptr, ptr, i64, ptr, ptr) nounwind\n");
    }
    if uses_select || module_uses_task_deadlines(m) {
        out.push_str("declare i64 @slime_monotonic_now_ns()\n");
    }
    if uses_select {
        out.push_str(
            r#"
declare i32 @slime_task_wait_fds(ptr, ptr, ptr, i64, i64)
"#,
        );
        if is_windows {
            out.push_str("declare i32 @WSAPoll(ptr, i32, i32)\n");
        } else {
            out.push_str("declare i32 @poll(ptr, i64, i32)\n");
        }
        out.push_str(
            r#"define internal void @__slime_select_disarm(ptr %armed, i64 %k) nounwind {
entry:
  %empty = icmp eq i64 %k, 0
  br i1 %empty, label %done, label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %ni, %loop ]
  %p = getelementptr ptr, ptr %armed, i64 %i
  %ch = load ptr, ptr %p, align 8
  call void @slime_chan_wake_disarm(ptr %ch)
  %ni = add i64 %i, 1
  %more = icmp ult i64 %ni, %k
  br i1 %more, label %loop, label %done
done:
  ret void
}
"#,
        );
    }
    out.push_str(
        r#"
declare ptr @slime_task_pool_create_default()
declare void @slime_task_pool_destroy(ptr)
declare ptr @slime_task_scope_create(ptr)
declare ptr @slime_task_scope_create_closed(ptr)
declare void @slime_task_scope_set_limit(ptr, i64)
declare i1 @slime_task_scope_set_running_limit(ptr, i64)
declare void @slime_task_scope_destroy(ptr)
declare i64 @slime_task_scope_spawn(ptr, i32, ptr, ptr, ptr)
declare i64 @slime_task_scope_spawn_fiber(ptr, i32, ptr, ptr, ptr)
declare i64 @slime_task_scope_spawn_fiber_guarded(ptr, i32, ptr, ptr, ptr, ptr)
declare void @slime_task_scope_cancel_all(ptr)
declare i32 @slime_task_scope_join_all(ptr, ptr, ptr, ptr)
declare i1 @slime_frame_register_on_cancel(ptr, i32, ptr, ptr, ptr)
declare ptr @slime_chan_create(ptr, i64, i64, ptr)
declare ptr @slime_chan_create_rendezvous(ptr, i64, ptr)
declare void @slime_chan_destroy(ptr)
declare i32 @slime_chan_try_send(ptr, ptr)
declare i32 @slime_chan_try_send_owned(ptr, ptr, ptr)
declare i32 @slime_chan_try_recv(ptr, ptr)
declare i32 @slime_chan_recv_state(ptr, ptr)
declare i32 @slime_chan_recv_wait_blocking(ptr, i64, ptr)
declare i32 @slime_chan_send_wait_blocking(ptr, ptr, i64, ptr)
declare void @slime_chan_close(ptr, i64)
declare void @slime_chan_get_stats(ptr, ptr)
declare ptr @slime_lock_create(ptr, ptr)
define weak void @__slime_task_push_lock(ptr %blk, i64 %tid, ptr %rel) nounwind #0 {
  ret void
}
define weak void @__slime_task_pop_lock(ptr %blk) nounwind #0 {
  ret void
}
define weak i64 @__slime_task_current_meta(i32 %code) nounwind #0 {
  ret i64 0
}
define internal void @__slime_lock_release_cb(ptr %blk, i64 %tid) nounwind #0 {
  %lk = load ptr, ptr %blk, align 8
  %tp = getelementptr i8, ptr %blk, i64 8
  store i64 0, ptr %tp, align 8
  call i1 @slime_lock_release(ptr %lk, i64 %tid)
  ret void
}
declare void @slime_lock_destroy(ptr)
declare i64 @slime_lock_acquire_blocking(ptr)
declare i1 @slime_lock_release(ptr, i64)
declare i1 @slime_par_for_reduce(i64, i64, i64, i64, ptr, ptr, ptr, ptr, ptr)

@__slime_tpool = internal global ptr null, align 8
@__slime_tlabel = private unnamed_addr constant [5 x i8] c"slm\00\00", align 1

define internal ptr @__slime_default_pool() nounwind #0 {
entry:
  %p = load atomic ptr, ptr @__slime_tpool acquire, align 8
  %ok = icmp ne ptr %p, null
  br i1 %ok, label %done, label %init
init:
  %np = call ptr @slime_task_pool_create_default()
  %res = cmpxchg ptr @__slime_tpool, ptr null, ptr %np acq_rel acquire, align 8
  %won = extractvalue { ptr, i1 } %res, 1
  br i1 %won, label %won_blk, label %lost_blk
won_blk:
  ret ptr %np
lost_blk:
  %old = extractvalue { ptr, i1 } %res, 0
  call void @slime_task_pool_destroy(ptr %np)
  ret ptr %old
done:
  ret ptr %p
}
"#,
    );
}

pub(crate) fn emit_conc_helpers(out: &mut String, m: &Module, options: &CodegenOptions, workers: &crate::emit::task_failure::Workers) {
    let target = options.target;
    let is_wasm = target == Target::Wasm32;
    if !is_wasm && module_uses_task_deadlines(m) {
        out.push_str(
            r#"define internal i32 @__slime_scope_dl_watch(ptr %frame, ptr %ctx_p) nounwind #0 {
  %wrap = load ptr, ptr %ctx_p, align 8
  %dl_p = getelementptr i8, ptr %ctx_p, i64 8
  %dl = load i64, ptr %dl_p, align 8
  %ch_p = getelementptr i8, ptr %wrap, i64 8
  %ch = load ptr, ptr %ch_p, align 8
  %tmp = alloca i64, align 8
  %rc = call i32 @slime_chan_recv_wait_blocking(ptr %ch, i64 %dl, ptr %tmp)
  %to = icmp eq i32 %rc, -2
  br i1 %to, label %expired, label %done
expired:
  %to_p = getelementptr i8, ptr %wrap, i64 32
  store atomic i64 1, ptr %to_p release, align 8
  %raw = load ptr, ptr %wrap, align 8
  call void @slime_task_scope_cancel_all(ptr %raw)
  br label %done
done:
  ret i32 2
}
"#,
        );
    }
    for f in &m.functions {
        let Some(intr) = &f.intrinsic else { continue };
        match intr {
            MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                if !is_wasm {
                    let _ = writeln!(
                        out,
                        "define internal i32 @__slime_task_wrap_{}(ptr %frame, ptr %ctx_p) nounwind #0 {{",
                        f.id.0
                    );
                    if let Some(cf) = on_cancel {
                        let _ = writeln!(
                            out,
                            "  call i1 @slime_frame_register_on_cancel(ptr %frame, i32 0, ptr @__slime_tlabel, ptr @__slime_cancel_wrap_{}, ptr %ctx_p)",
                            f.id.0
                        );
                        let _ = cf;
                    }
                    let _ = writeln!(out, "  %arg = ptrtoint ptr %ctx_p to i64");
                    workers.invoke(out, &m.functions[task_fn.index()], "%arg");
                    let _ = writeln!(out, "  %bad = icmp ne i32 %rc, 0");
                    let _ = writeln!(out, "  br i1 %bad, label %trapped, label %ok");
                    let _ = writeln!(out, "trapped:");
                    let _ = writeln!(out, "  ret i32 4");
                    let _ = writeln!(out, "ok:");
                    let _ = writeln!(out, "  ret i32 2");
                    let _ = writeln!(out, "}}");
                    if let Some(df) = discard {
                        let name = &m.functions[df.index()].name;
                        let _ = writeln!(out, "define internal void @__slime_discard_{}(ptr %ctx) nounwind #0 {{", f.id.0);
                        let _ = writeln!(out, "  %arg = ptrtoint ptr %ctx to i64");
                        let _ = writeln!(out, "  call void @{name}(i64 %arg)");
                        let _ = writeln!(out, "  ret void");
                        let _ = writeln!(out, "}}");
                    }
                    if let Some(cf) = on_cancel {
                        let cf_name = &m.functions[cf.index()].name;
                        let _ = writeln!(
                            out,
                            "define internal void @__slime_cancel_wrap_{}(ptr %frame, i32 %slot, ptr %ctx_p) nounwind #0 {{",
                            f.id.0
                        );
                        let _ = writeln!(out, "  %arg = ptrtoint ptr %ctx_p to i64");
                        let _ = writeln!(out, "  call void @{cf_name}(i64 %arg)");
                        let _ = writeln!(out, "  ret void");
                        let _ = writeln!(out, "}}");
                    }
                }
            }
            MirIntrinsic::TaskScopeRun { tasks, on_cancel } if !is_wasm => {
                for (i, &tf) in tasks.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "define internal i32 @__slime_srun_{}_{i}(ptr %frame, ptr %ctx_p) nounwind #0 {{",
                        f.id.0
                    );
                    let _ = writeln!(out, "  %slot = getelementptr i8, ptr %ctx_p, i64 0");
                    let _ = writeln!(out, "  %uarg = load i64, ptr %slot, align 8");
                    let _ = writeln!(out, "  %trap_p = getelementptr i8, ptr %ctx_p, i64 8");
                    workers.invoke(out, &m.functions[tf.index()], "%uarg");
                    let _ = writeln!(out, "  %bad = icmp ne i32 %rc, 0");
                    let _ = writeln!(out, "  br i1 %bad, label %trapped, label %ok");
                    let _ = writeln!(out, "trapped:");
                    let _ = writeln!(
                        out,
                        "  %old = cmpxchg ptr %trap_p, i32 0, i32 %rc acq_rel acquire, align 4"
                    );
                    let _ = writeln!(out, "  ret i32 4");
                    let _ = writeln!(out, "ok:");
                    let _ = writeln!(out, "  ret i32 2");
                    let _ = writeln!(out, "}}");
                    if let Some(&cf) = on_cancel.get(i) {
                        let cf_name = &m.functions[cf.index()].name;
                        let _ = writeln!(
                            out,
                            "define internal void @__slime_srun_cancel_{}_{i}(ptr %ctx_p) nounwind #0 {{",
                            f.id.0
                        );
                        let _ = writeln!(out, "  %uarg = load i64, ptr %ctx_p, align 8");
                        let _ = writeln!(out, "  call void @{cf_name}(i64 %uarg)");
                        let _ = writeln!(out, "  ret void");
                        let _ = writeln!(out, "}}");
                    }
                }
            }
            MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge, .. } => {
                let lty = llvm_type(m, elem_ty);
                let (sz, al) = llvm_type_size_align(m, elem_ty, target);
                let map_name = &m.functions[map_leaf.index()].name;
                let merge_name = &m.functions[merge.index()].name;
                if is_wasm {
                    let _ = writeln!(
                        out,
                        "define internal void @__slime_pf_rec_{}(i64 %lo, i64 %hi, i64 %leaf, ptr %id_p, i64 %uctx, ptr %out_p) nounwind #0 {{",
                        f.id.0
                    );
                    let _ = writeln!(out, "  %n = sub i64 %hi, %lo");
                    let _ = writeln!(out, "  %is_leaf = icmp ule i64 %n, %leaf");
                    let _ = writeln!(out, "  br i1 %is_leaf, label %leaf_blk, label %split_blk");
                    let _ = writeln!(out, "leaf_blk:");
                    let _ = writeln!(out, "  %iv = load {lty}, ptr %id_p, align {al}");
                    let _ = writeln!(out, "  store {lty} %iv, ptr %out_p, align {al}");
                    let _ = writeln!(out, "  call void @{map_name}(i64 %lo, i64 %hi, ptr %out_p, i64 %uctx)");
                    let _ = writeln!(out, "  ret void");
                    let _ = writeln!(out, "split_blk:");
                    let _ = writeln!(out, "  %half = udiv i64 %n, 2");
                    let _ = writeln!(out, "  %mid = add i64 %lo, %half");
                    let _ = writeln!(out, "  %lbuf = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  %rbuf = alloca {lty}, align {al}");
                    let _ = writeln!(
                        out,
                        "  call void @__slime_pf_rec_{}(i64 %lo, i64 %mid, i64 %leaf, ptr %id_p, i64 %uctx, ptr %lbuf)",
                        f.id.0
                    );
                    let _ = writeln!(
                        out,
                        "  call void @__slime_pf_rec_{}(i64 %mid, i64 %hi, i64 %leaf, ptr %id_p, i64 %uctx, ptr %rbuf)",
                        f.id.0
                    );
                    let _ = writeln!(out, "  call void @{merge_name}(ptr %lbuf, ptr %rbuf, ptr %out_p, i64 %uctx)");
                    let _ = writeln!(out, "  ret void");
                    let _ = writeln!(out, "}}");
                    let _ = sz;
                } else {
                    let wrapped = workers.contains(*map_leaf) || workers.contains(*merge);
                    let _ = writeln!(
                        out,
                        "define internal void @__slime_pf_leaf_{}(i64 %lo, i64 %hi, ptr %acc, ptr %uctx_p) nounwind #0 {{",
                        f.id.0
                    );
                    if wrapped {
                        let _ = writeln!(out, "  %uctx = load i64, ptr %uctx_p, align 8");
                        if workers.contains(*map_leaf) {
                            let _ = writeln!(out, "  %err_p = getelementptr i8, ptr %uctx_p, i64 8");
                            let _ = writeln!(out, "  %lerr = alloca i32, align 4");
                            let _ = writeln!(out, "  store i32 0, ptr %lerr, align 4");
                            let _ = writeln!(out, "  call void @__slime.worker.{}(i64 %lo, i64 %hi, ptr %acc, i64 %uctx, ptr %lerr)", map_leaf.0);
                            let _ = writeln!(out, "  %ec = load i32, ptr %lerr, align 4");
                            let _ = writeln!(out, "  %bad = icmp ne i32 %ec, 0");
                            let _ = writeln!(out, "  br i1 %bad, label %fail, label %ok");
                            let _ = writeln!(out, "fail:");
                            let _ = writeln!(out, "  %old = cmpxchg ptr %err_p, i32 0, i32 %ec acq_rel acquire, align 4");
                            let _ = writeln!(out, "  ret void");
                            let _ = writeln!(out, "ok:");
                            let _ = writeln!(out, "  ret void");
                        } else {
                            let _ = writeln!(out, "  call void @{map_name}(i64 %lo, i64 %hi, ptr %acc, i64 %uctx)");
                            let _ = writeln!(out, "  ret void");
                        }
                    } else {
                        let _ = writeln!(out, "  %uctx = ptrtoint ptr %uctx_p to i64");
                        let _ = writeln!(out, "  call void @{map_name}(i64 %lo, i64 %hi, ptr %acc, i64 %uctx)");
                        let _ = writeln!(out, "  ret void");
                    }
                    let _ = writeln!(out, "}}");
                    let _ = writeln!(
                        out,
                        "define internal void @__slime_pf_merge_{}(ptr %lp, ptr %rp, ptr %op, ptr %uctx_p) nounwind #0 {{",
                        f.id.0
                    );
                    if wrapped {
                        let _ = writeln!(out, "  %uctx = load i64, ptr %uctx_p, align 8");
                        if workers.contains(*merge) {
                            let _ = writeln!(out, "  %err_p = getelementptr i8, ptr %uctx_p, i64 8");
                            let _ = writeln!(out, "  %lerr = alloca i32, align 4");
                            let _ = writeln!(out, "  store i32 0, ptr %lerr, align 4");
                            let _ = writeln!(out, "  call void @__slime.worker.{}(ptr %lp, ptr %rp, ptr %op, i64 %uctx, ptr %lerr)", merge.0);
                            let _ = writeln!(out, "  %ec = load i32, ptr %lerr, align 4");
                            let _ = writeln!(out, "  %bad = icmp ne i32 %ec, 0");
                            let _ = writeln!(out, "  br i1 %bad, label %fail, label %ok");
                            let _ = writeln!(out, "fail:");
                            let _ = writeln!(out, "  %old = cmpxchg ptr %err_p, i32 0, i32 %ec acq_rel acquire, align 4");
                            let _ = writeln!(out, "  ret void");
                            let _ = writeln!(out, "ok:");
                            let _ = writeln!(out, "  ret void");
                        } else {
                            let _ = writeln!(out, "  call void @{merge_name}(ptr %lp, ptr %rp, ptr %op, i64 %uctx)");
                            let _ = writeln!(out, "  ret void");
                        }
                    } else {
                        let _ = writeln!(out, "  %uctx = ptrtoint ptr %uctx_p to i64");
                        let _ = writeln!(out, "  call void @{merge_name}(ptr %lp, ptr %rp, ptr %op, i64 %uctx)");
                        let _ = writeln!(out, "  ret void");
                    }
                    let _ = writeln!(out, "}}");
                }
            }
            _ => {}
        }
    }
}

// Wasm executes tasks inline. An occupied lock here means the current
// callback would borrow its own payload mutably for a second time.
// Header layout (32 bytes): { ptr raw_lock (0), i64 holder_tid (8), i64 poison_code (16), i64 poison_meta (24) }.
fn emit_wasm_lock_acquire(out: &mut String) {
    out.push_str(
        "  %pp = getelementptr i8, ptr %blk, i64 16
  %pcode = load i64, ptr %pp, align 8
  %poisoned = icmp ne i64 %pcode, 0
  br i1 %poisoned, label %poison_fail, label %chk_owner
poison_fail:
  call void @__slime_trap(i32 5)
  unreachable
chk_owner:
  %tp = getelementptr i8, ptr %blk, i64 8
  %owner = load i64, ptr %tp, align 8
  %busy = icmp ne i64 %owner, 0
  br i1 %busy, label %fail, label %held
fail:
  call void @__slime_trap(i32 5)
  unreachable
held:
  store i64 1, ptr %tp, align 8
",
    );
}

fn emit_lock_acquire(out: &mut String, ret_hdr: &str, workers: &crate::emit::IntrinsicWorkers<'_>) {
    out.push_str(
        "  %lk = load ptr, ptr %blk, align 8
  %tid = call i64 @slime_lock_acquire_blocking(ptr %lk)
  %failed = icmp eq i64 %tid, 0
  br i1 %failed, label %fail, label %chk_poison
chk_poison:
  %pp = getelementptr i8, ptr %blk, i64 16
  %pcode = load i64, ptr %pp, align 8
  %poisoned = icmp ne i64 %pcode, 0
  br i1 %poisoned, label %poison_rel, label %held
poison_rel:
  call i1 @slime_lock_release(ptr %lk, i64 %tid)
  br label %fail
fail:
",
    );
    if workers.current.is_some() {
        let _ = writeln!(out, "  store i32 {}, ptr %worker_failed", slime_mir::TrapCode::Panic as u32);
        if ret_hdr == "void" {
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(out, "  ret {ret_hdr} zeroinitializer");
        }
    } else {
        let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
        let _ = writeln!(out, "  unreachable");
    }
    let _ = writeln!(out, "held:");
}

pub(crate) fn emit_conc_intrinsic(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    intr: &MirIntrinsic,
    ret_hdr: &str,
    workers: crate::emit::IntrinsicWorkers<'_>,
) -> bool {
    let target = options.target;
    let is_wasm = target == Target::Wasm32;
    let wasm_coro = workers.coro.filter(|_| is_wasm);
    let uses_wasm_sched = wasm_coro.is_some();
    let lock_hdr = crate::emit::wasm_sched::lock_hdr_bytes(m, target);
    match intr {
        MirIntrinsic::AtomicU64New => {
            let _ = writeln!(out, "  %p = call ptr @__slime_alloc(i64 8)");
            let _ = writeln!(out, "  store i64 %p0, ptr %p, align 8");
            let _ = writeln!(out, "  %h = ptrtoint ptr %p to i64");
            let _ = writeln!(out, "  ret i64 %h");
        }
        MirIntrinsic::AtomicU64Load => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %v = load i64, ptr %p, align 8");
            } else {
                let _ = writeln!(out, "  %v = load atomic i64, ptr %p seq_cst, align 8");
            }
            let _ = writeln!(out, "  ret i64 %v");
        }
        MirIntrinsic::AtomicU64Store => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  store i64 %p1, ptr %p, align 8");
            } else {
                let _ = writeln!(out, "  store atomic i64 %p1, ptr %p seq_cst, align 8");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::AtomicU64FetchAdd => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %old = load i64, ptr %p, align 8");
                let _ = writeln!(out, "  %nxt = add i64 %old, %p1");
                let _ = writeln!(out, "  store i64 %nxt, ptr %p, align 8");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw add ptr %p, i64 %p1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  ret i64 %old");
        }
        MirIntrinsic::AtomicU64CompareExchange => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %old = load i64, ptr %p, align 8");
                let _ = writeln!(out, "  %eq = icmp eq i64 %old, %p1");
                let _ = writeln!(out, "  %nv = select i1 %eq, i64 %p2, i64 %old");
                let _ = writeln!(out, "  store i64 %nv, ptr %p, align 8");
            } else {
                let _ = writeln!(out, "  %r = cmpxchg ptr %p, i64 %p1, i64 %p2 acq_rel acquire, align 8");
                let _ = writeln!(out, "  %old = extractvalue {{ i64, i1 }} %r, 0");
            }
            let _ = writeln!(out, "  ret i64 %old");
        }
        MirIntrinsic::AtomicU64Drop | MirIntrinsic::AtomicBoolDrop => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            let _ = writeln!(out, "  call void @__slime_free(ptr %p)");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::AtomicBoolNew => {
            let _ = writeln!(out, "  %p = call ptr @__slime_alloc(i64 8)");
            let _ = writeln!(out, "  %bv = zext i1 %p0 to i8");
            let _ = writeln!(out, "  store i8 %bv, ptr %p, align 1");
            let _ = writeln!(out, "  %h = ptrtoint ptr %p to i64");
            let _ = writeln!(out, "  ret i64 %h");
        }
        MirIntrinsic::AtomicBoolLoad => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %bv = load i8, ptr %p, align 1");
            } else {
                let _ = writeln!(out, "  %bv = load atomic i8, ptr %p seq_cst, align 1");
            }
            let _ = writeln!(out, "  %b = icmp ne i8 %bv, 0");
            let _ = writeln!(out, "  ret i1 %b");
        }
        MirIntrinsic::AtomicBoolStore => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            let _ = writeln!(out, "  %bv = zext i1 %p1 to i8");
            if is_wasm {
                let _ = writeln!(out, "  store i8 %bv, ptr %p, align 1");
            } else {
                let _ = writeln!(out, "  store atomic i8 %bv, ptr %p seq_cst, align 1");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::AtomicBoolSwap => {
            let _ = writeln!(out, "  %p = inttoptr i64 %p0 to ptr");
            let _ = writeln!(out, "  %bv = zext i1 %p1 to i8");
            if is_wasm {
                let _ = writeln!(out, "  %old = load i8, ptr %p, align 1");
                let _ = writeln!(out, "  store i8 %bv, ptr %p, align 1");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw xchg ptr %p, i8 %bv acq_rel, align 1");
            }
            let _ = writeln!(out, "  %b = icmp ne i8 %old, 0");
            let _ = writeln!(out, "  ret i1 %b");
        }
        MirIntrinsic::ChanNew { elem_ty } => {
            let (sz, _) = llvm_type_size_align(m, elem_ty, target);
            let esz = sz.max(1);
            if uses_wasm_sched {
                let _ = writeln!(out, "  %cap0 = icmp eq i64 %p0, 0");
                let _ = writeln!(out, "  %cap = select i1 %cap0, i64 1, i64 %p0");
                let _ = writeln!(out, "  %data_sz = mul i64 %cap, {esz}");
                let _ = writeln!(out, "  %tot = add i64 80, %data_sz");
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 %tot)");
                let _ = writeln!(out, "  call void @llvm.memset.p0.p0.i64(ptr %blk, i8 0, i64 80, i1 false)");
                let _ = writeln!(out, "  store i64 %cap, ptr %blk, align 8");
                let _ = writeln!(out, "  %f40 = getelementptr i8, ptr %blk, i64 40");
                let _ = writeln!(out, "  store i64 {sz}, ptr %f40, align 8");
                let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else if is_wasm {
                // Header: { i64 cap, i64 head, i64 tail, i64 len, i64 closed, i64 elem_sz } = 48 B + cap * esz.
                let _ = writeln!(out, "  %cap0 = icmp eq i64 %p0, 0");
                let _ = writeln!(out, "  %cap = select i1 %cap0, i64 1, i64 %p0");
                let _ = writeln!(out, "  %data_sz = mul i64 %cap, {esz}");
                let _ = writeln!(out, "  %tot = add i64 48, %data_sz");
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 %tot)");
                let _ = writeln!(out, "  store i64 %cap, ptr %blk, align 8");
                for (off, val) in [(8, 0), (16, 0), (24, 0), (32, 0), (40, esz as i64)] {
                    let _ = writeln!(out, "  %f{off} = getelementptr i8, ptr %blk, i64 {off}");
                    let _ = writeln!(out, "  store i64 {val}, ptr %f{off}, align 8");
                }
                let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else {
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %cap0 = icmp eq i64 %p0, 0");
                let _ = writeln!(out, "  %cap = select i1 %cap0, i64 1, i64 %p0");
                let _ = writeln!(out, "  %ch = call ptr @slime_chan_create(ptr %pool, i64 %cap, i64 {esz}, ptr @__slime_tlabel)");
                let _ = writeln!(out, "  %h = ptrtoint ptr %ch to i64");
                let _ = writeln!(out, "  ret i64 %h");
            }
        }
        MirIntrinsic::ChanNewRendezvous { elem_ty } => {
            let (sz, _) = llvm_type_size_align(m, elem_ty, target);
            let esz = sz.max(1);
            if uses_wasm_sched {
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 80)");
                let _ = writeln!(out, "  call void @llvm.memset.p0.p0.i64(ptr %blk, i8 0, i64 80, i1 false)");
                let _ = writeln!(out, "  %f40 = getelementptr i8, ptr %blk, i64 40");
                let _ = writeln!(out, "  store i64 {sz}, ptr %f40, align 8");
                let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else if is_wasm {
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 48)");
                let _ = writeln!(out, "  store i64 0, ptr %blk, align 8");
                for (off, val) in [(8, 0), (16, 0), (24, 0), (32, 0), (40, esz as i64)] {
                    let _ = writeln!(out, "  %f{off} = getelementptr i8, ptr %blk, i64 {off}");
                    let _ = writeln!(out, "  store i64 {val}, ptr %f{off}, align 8");
                }
                let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else {
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %ch = call ptr @slime_chan_create_rendezvous(ptr %pool, i64 {esz}, ptr @__slime_tlabel)");
                let _ = writeln!(out, "  %h = ptrtoint ptr %ch to i64");
                let _ = writeln!(out, "  ret i64 %h");
            }
        }
        MirIntrinsic::ChanSend { elem_ty } => {
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let lty = llvm_type(m, elem_ty);
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            if uses_wasm_sched {
                let item_ptr = if sz == 0 {
                    "null"
                } else if abi::indirect(m, elem_ty, options).is_some() {
                    "%p1"
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %is = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %is, align {cal}");
                    "%is"
                } else {
                    let _ = writeln!(out, "  %is = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  store {lty} %p1, ptr %is, align {al}");
                    "%is"
                };
                let _ = writeln!(out, "  %rc = call i32 @__slime_ws_chan_send_fast(ptr %ch, ptr {item_ptr}, i64 {sz})");
                let _ = writeln!(out, "  %ok = icmp eq i32 %rc, 1");
                let _ = writeln!(out, "  ret i1 %ok");
            } else if is_wasm {
                let _ = writeln!(out, "  %cap = load i64, ptr %ch, align 8");
                let _ = writeln!(out, "  %tail_p = getelementptr i8, ptr %ch, i64 16");
                let _ = writeln!(out, "  %len_p = getelementptr i8, ptr %ch, i64 24");
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  %cl = load i64, ptr %cl_p, align 8");
                let _ = writeln!(out, "  %len = load i64, ptr %len_p, align 8");
                let _ = writeln!(out, "  %is_cl = icmp ne i64 %cl, 0");
                let _ = writeln!(out, "  %full = icmp uge i64 %len, %cap");
                let _ = writeln!(out, "  %bad = or i1 %is_cl, %full");
                let _ = writeln!(out, "  br i1 %bad, label %fail, label %ok");
                let _ = writeln!(out, "ok:");
                let _ = writeln!(out, "  %tail = load i64, ptr %tail_p, align 8");
                let _ = writeln!(out, "  %off = mul i64 %tail, {}", sz.max(1));
                let _ = writeln!(out, "  %boff = add i64 48, %off");
                let _ = writeln!(out, "  %slot = getelementptr i8, ptr %ch, i64 %boff");
                let _ = writeln!(out, "  store {lty} %p1, ptr %slot, align {al}");
                let _ = writeln!(out, "  %t1 = add i64 %tail, 1");
                let _ = writeln!(out, "  %t2 = urem i64 %t1, %cap");
                let _ = writeln!(out, "  store i64 %t2, ptr %tail_p, align 8");
                let _ = writeln!(out, "  %l1 = add i64 %len, 1");
                let _ = writeln!(out, "  store i64 %l1, ptr %len_p, align 8");
                let _ = writeln!(out, "  ret i1 true");
                let _ = writeln!(out, "fail:");
                let _ = writeln!(out, "  ret i1 false");
            } else {
                let item_ptr = if abi::indirect(m, elem_ty, options).is_some() {
                    "%p1"
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %is = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %is, align {cal}");
                    "%is"
                } else {
                    let _ = writeln!(out, "  %is = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  store {lty} %p1, ptr %is, align {al}");
                    "%is"
                };
                let _ = writeln!(out, "  %rc = call i32 @slime_chan_try_send(ptr %ch, ptr {item_ptr})");
                let _ = writeln!(out, "  %ok = icmp eq i32 %rc, 1");
                let _ = writeln!(out, "  ret i1 %ok");
            }
        }
        MirIntrinsic::ChanTrySendOwned { elem_ty } => {
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let lty = llvm_type(m, elem_ty);
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            if uses_wasm_sched {
                let item_ptr = if sz == 0 {
                    "null"
                } else if abi::indirect(m, elem_ty, options).is_some() {
                    "%p1"
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %is = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %is, align {cal}");
                    "%is"
                } else {
                    let _ = writeln!(out, "  %is = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  store {lty} %p1, ptr %is, align {al}");
                    "%is"
                };
                let _ = writeln!(out, "  %rc = call i32 @__slime_ws_chan_send_fast(ptr %ch, ptr {item_ptr}, i64 {sz})");
                let _ = writeln!(out, "  %ok = icmp eq i32 %rc, 1");
                let _ = writeln!(out, "  br i1 %ok, label %sent, label %rej");
                let _ = writeln!(out, "sent:");
                let _ = writeln!(out, "  ret i32 1");
                let _ = writeln!(out, "rej:");
                if sz > 0 {
                    let _ = writeln!(out, "  call void @llvm.memcpy.p0.p0.i64(ptr %p2, ptr {item_ptr}, i64 {sz}, i1 false)");
                }
                let _ = writeln!(out, "  ret i32 %rc");
            } else if is_wasm {
                let _ = writeln!(out, "  %cap = load i64, ptr %ch, align 8");
                let _ = writeln!(out, "  %tail_p = getelementptr i8, ptr %ch, i64 16");
                let _ = writeln!(out, "  %len_p = getelementptr i8, ptr %ch, i64 24");
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  %cl = load i64, ptr %cl_p, align 8");
                let _ = writeln!(out, "  %len = load i64, ptr %len_p, align 8");
                let _ = writeln!(out, "  %is_cl = icmp ne i64 %cl, 0");
                let _ = writeln!(out, "  %full = icmp uge i64 %len, %cap");
                let _ = writeln!(out, "  %bad = or i1 %is_cl, %full");
                let _ = writeln!(out, "  br i1 %bad, label %fail, label %ok");
                let _ = writeln!(out, "ok:");
                let _ = writeln!(out, "  %tail = load i64, ptr %tail_p, align 8");
                let _ = writeln!(out, "  %off = mul i64 %tail, {}", sz.max(1));
                let _ = writeln!(out, "  %boff = add i64 48, %off");
                let _ = writeln!(out, "  %slot = getelementptr i8, ptr %ch, i64 %boff");
                let _ = writeln!(out, "  store {lty} %p1, ptr %slot, align {al}");
                let _ = writeln!(out, "  %t1 = add i64 %tail, 1");
                let _ = writeln!(out, "  %t2 = urem i64 %t1, %cap");
                let _ = writeln!(out, "  store i64 %t2, ptr %tail_p, align 8");
                let _ = writeln!(out, "  %l1 = add i64 %len, 1");
                let _ = writeln!(out, "  store i64 %l1, ptr %len_p, align 8");
                let _ = writeln!(out, "  ret i32 1");
                let _ = writeln!(out, "fail:");
                let _ = writeln!(out, "  store {lty} %p1, ptr %p2, align {al}");
                let _ = writeln!(out, "  %rv = select i1 %is_cl, i32 -1, i32 0");
                let _ = writeln!(out, "  ret i32 %rv");
            } else {
                let item_ptr = if abi::indirect(m, elem_ty, options).is_some() {
                    "%p1"
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %is = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %is, align {cal}");
                    "%is"
                } else {
                    let _ = writeln!(out, "  %is = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  store {lty} %p1, ptr %is, align {al}");
                    "%is"
                };
                let _ = writeln!(out, "  %rc = call i32 @slime_chan_try_send_owned(ptr %ch, ptr {item_ptr}, ptr %p2)");
                let _ = writeln!(out, "  ret i32 %rc");
            }
        }
        MirIntrinsic::ChanRecv { elem_ty } | MirIntrinsic::ChanTryRecv { elem_ty } | MirIntrinsic::ChanRecvState { elem_ty } => {
            let is_try = matches!(intr, MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanRecvState { .. });
            let is_state = matches!(intr, MirIntrinsic::ChanRecvState { .. });
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let lty = llvm_type(m, elem_ty);
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            if uses_wasm_sched {
                let _ = writeln!(out, "  %rc = call i32 @__slime_ws_chan_recv_fast(ptr %ch, ptr %p1, i64 {sz})");
                if is_try {
                    let _ = writeln!(out, "  ret i32 %rc");
                } else {
                    let _ = writeln!(out, "  %ok = icmp eq i32 %rc, 1");
                    let _ = writeln!(out, "  ret i1 %ok");
                }
            } else if is_wasm {
                let _ = writeln!(out, "  %cap = load i64, ptr %ch, align 8");
                let _ = writeln!(out, "  %head_p = getelementptr i8, ptr %ch, i64 8");
                let _ = writeln!(out, "  %len_p = getelementptr i8, ptr %ch, i64 24");
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  %len = load i64, ptr %len_p, align 8");
                let _ = writeln!(out, "  %empty = icmp eq i64 %len, 0");
                let _ = writeln!(out, "  br i1 %empty, label %miss, label %hit");
                let _ = writeln!(out, "hit:");
                let _ = writeln!(out, "  %head = load i64, ptr %head_p, align 8");
                let _ = writeln!(out, "  %off = mul i64 %head, {}", sz.max(1));
                let _ = writeln!(out, "  %boff = add i64 48, %off");
                let _ = writeln!(out, "  %slot = getelementptr i8, ptr %ch, i64 %boff");
                let _ = writeln!(out, "  %v = load {lty}, ptr %slot, align {al}");
                let _ = writeln!(out, "  store {lty} %v, ptr %p1, align {al}");
                let _ = writeln!(out, "  %h1 = add i64 %head, 1");
                let _ = writeln!(out, "  %h2 = urem i64 %h1, %cap");
                let _ = writeln!(out, "  store i64 %h2, ptr %head_p, align 8");
                let _ = writeln!(out, "  %l1 = sub i64 %len, 1");
                let _ = writeln!(out, "  store i64 %l1, ptr %len_p, align 8");
                let _ = writeln!(out, "  ret {}", if is_try { "i32 1" } else { "i1 true" });
                let _ = writeln!(out, "miss:");
                if is_try {
                    let _ = writeln!(out, "  %cl = load i64, ptr %cl_p, align 8");
                    let _ = writeln!(out, "  %is_cl = icmp ne i64 %cl, 0");
                    let _ = writeln!(out, "  %rv = select i1 %is_cl, i32 -1, i32 0");
                    let _ = writeln!(out, "  ret i32 %rv");
                } else {
                    let _ = writeln!(out, "  ret i1 false");
                }
            } else {
                let sym = if is_state { "slime_chan_recv_state" } else { "slime_chan_try_recv" };
                let _ = writeln!(out, "  %rc = call i32 @{sym}(ptr %ch, ptr %p1)");
                if is_try {
                    let _ = writeln!(out, "  ret i32 %rc");
                } else {
                    let _ = writeln!(out, "  %ok = icmp eq i32 %rc, 1");
                    let _ = writeln!(out, "  ret i1 %ok");
                }
            }
        }
        MirIntrinsic::ChanRecvWait { .. } => {
            if is_wasm {
                let _ = writeln!(out, "  unreachable");
            } else {
                let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %rc = call i32 @slime_chan_recv_wait_blocking(ptr %ch, i64 %p1, ptr %p2)");
                let _ = writeln!(out, "  ret i32 %rc");
            }
        }
        MirIntrinsic::ChanSelectWait => {
            if is_wasm {
                let _ = writeln!(out, "  %empty = icmp eq i64 %p1, 0");
                let _ = writeln!(out, "  br i1 %empty, label %all_closed, label %sel_entry");
                let _ = writeln!(out, "sel_entry:");
                let _ = writeln!(out, "  br label %probe");
                let _ = writeln!(out, "probe:");
                let _ = writeln!(out, "  %i = phi i64 [ 0, %sel_entry ], [ %ni, %next ]");
                let _ = writeln!(out, "  %open = phi i64 [ 0, %sel_entry ], [ %nopen, %next ]");
                let _ = writeln!(out, "  %cp = getelementptr i64, ptr %p0, i64 %i");
                let _ = writeln!(out, "  %chv = load i64, ptr %cp, align 8");
                let _ = writeln!(out, "  %skip = icmp eq i64 %chv, 0");
                let _ = writeln!(out, "  br i1 %skip, label %next, label %chk");
                let _ = writeln!(out, "chk:");
                let _ = writeln!(out, "  %ch = inttoptr i64 %chv to ptr");
                let _ = writeln!(out, "  %lp = getelementptr i8, ptr %ch, i64 24");
                let _ = writeln!(out, "  %len = load i64, ptr %lp, align 8");
                let _ = writeln!(out, "  %clp = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  %cl = load i64, ptr %clp, align 8");
                let _ = writeln!(out, "  %r1 = icmp ne i64 %len, 0");
                let _ = writeln!(out, "  %r2 = icmp ne i64 %cl, 0");
                if uses_wasm_sched {
                    let _ = writeln!(out, "  %shp = getelementptr i8, ptr %ch, i64 56");
                    let _ = writeln!(out, "  %sh = load ptr, ptr %shp, align 4");
                    let _ = writeln!(out, "  %r3 = icmp ne ptr %sh, null");
                    let _ = writeln!(out, "  %r12 = or i1 %r1, %r2");
                    let _ = writeln!(out, "  %rdy = or i1 %r12, %r3");
                } else {
                    let _ = writeln!(out, "  %rdy = or i1 %r1, %r2");
                }
                let _ = writeln!(out, "  br i1 %rdy, label %hit, label %inc_open");
                let _ = writeln!(out, "inc_open:");
                let _ = writeln!(out, "  %op1 = add i64 %open, 1");
                let _ = writeln!(out, "  br label %next");
                let _ = writeln!(out, "next:");
                let _ = writeln!(out, "  %nopen = phi i64 [ %open, %probe ], [ %op1, %inc_open ]");
                let _ = writeln!(out, "  %ni = add i64 %i, 1");
                let _ = writeln!(out, "  %more = icmp ult i64 %ni, %p1");
                let _ = writeln!(out, "  br i1 %more, label %probe, label %fin");
                let _ = writeln!(out, "hit:");
                let _ = writeln!(out, "  %idx = trunc i64 %i to i32");
                let _ = writeln!(out, "  ret i32 %idx");
                let _ = writeln!(out, "fin:");
                let _ = writeln!(out, "  %none = icmp eq i64 %nopen, 0");
                let _ = writeln!(out, "  br i1 %none, label %all_closed, label %to");
                let _ = writeln!(out, "all_closed:");
                let _ = writeln!(out, "  ret i32 -1");
                let _ = writeln!(out, "to:");
                let _ = writeln!(out, "  ret i32 -2");
            } else {
                let is_windows = options.native_triple.contains("windows");
                let (pfd_ty, pfd_align, pfd_stride, pfd_ev_off, pfd_rv_off, pfd_pollin) =
                    if is_windows {
                        ("[2 x i64]", 8, 16, 8, 10, 0x0300)
                    } else {
                        ("[2 x i32]", 4, 8, 4, 6, 1)
                    };
                let _ = writeln!(out, "  %empty = icmp eq i64 %p1, 0");
                let _ = writeln!(out, "  br i1 %empty, label %ret_all_closed, label %alloc");
                let _ = writeln!(out, "alloc:");
                let _ = writeln!(out, "  %st = alloca [128 x i8], align 8");
                let _ = writeln!(out, "  %fds = alloca i32, i64 %p1, align 4");
                let _ = writeln!(out, "  %evs = alloca i16, i64 %p1, align 2");
                let _ = writeln!(out, "  %revs = alloca i16, i64 %p1, align 2");
                let _ = writeln!(out, "  %orig = alloca i32, i64 %p1, align 4");
                let _ = writeln!(out, "  %armed = alloca ptr, i64 %p1, align 8");
                let _ = writeln!(out, "  %pfds = alloca {pfd_ty}, i64 %p1, align {pfd_align}");
                let _ = writeln!(out, "  %has_dl = icmp ne i64 %p2, -1");
                let _ = writeln!(out, "  br label %sel_loop");
                let _ = writeln!(out, "sel_loop:");
                let _ = writeln!(out, "  br label %arm_loop");
                let _ = writeln!(out, "arm_loop:");
                let _ = writeln!(out, "  %i = phi i64 [ 0, %sel_loop ], [ %ni, %arm_next ]");
                let _ = writeln!(out, "  %k = phi i64 [ 0, %sel_loop ], [ %nk, %arm_next ]");
                let _ = writeln!(out, "  %cp = getelementptr i64, ptr %p0, i64 %i");
                let _ = writeln!(out, "  %chv = load i64, ptr %cp, align 8");
                let _ = writeln!(out, "  %skip = icmp eq i64 %chv, 0");
                let _ = writeln!(out, "  br i1 %skip, label %arm_next, label %do_arm");
                let _ = writeln!(out, "do_arm:");
                let _ = writeln!(out, "  %ch = inttoptr i64 %chv to ptr");
                let _ = writeln!(out, "  %wfd = call i32 @slime_chan_wake_fd(ptr %ch)");
                let _ = writeln!(out, "  %bad_fd = icmp slt i32 %wfd, 0");
                let _ = writeln!(out, "  br i1 %bad_fd, label %ret_cancel_disarm, label %arm_ok");
                let _ = writeln!(out, "arm_ok:");
                let _ = writeln!(out, "  call void @slime_chan_wake_arm(ptr %ch)");
                let _ = writeln!(out, "  %ap = getelementptr ptr, ptr %armed, i64 %k");
                let _ = writeln!(out, "  store ptr %ch, ptr %ap, align 8");
                let _ = writeln!(out, "  %nk1 = add i64 %k, 1");
                let _ = writeln!(out, "  %fp = getelementptr i32, ptr %fds, i64 %k");
                let _ = writeln!(out, "  store i32 %wfd, ptr %fp, align 4");
                let _ = writeln!(out, "  %ep = getelementptr i16, ptr %evs, i64 %k");
                let _ = writeln!(out, "  store i16 {pfd_pollin}, ptr %ep, align 2");
                let _ = writeln!(out, "  %rp = getelementptr i16, ptr %revs, i64 %k");
                let _ = writeln!(out, "  store i16 0, ptr %rp, align 2");
                let _ = writeln!(out, "  %op = getelementptr i32, ptr %orig, i64 %k");
                let _ = writeln!(out, "  %i32v = trunc i64 %i to i32");
                let _ = writeln!(out, "  store i32 %i32v, ptr %op, align 4");
                for off in [0, 8, 16, 24, 32] {
                    let _ = writeln!(out, "  %z{off} = getelementptr i8, ptr %st, i64 {off}");
                    let _ = writeln!(out, "  store i64 0, ptr %z{off}, align 8");
                }
                let _ = writeln!(out, "  call void @slime_chan_get_stats(ptr %ch, ptr %st)");
                let _ = writeln!(out, "  %len = load i64, ptr %st, align 8");
                let _ = writeln!(out, "  %clp = getelementptr i8, ptr %st, i64 16");
                let _ = writeln!(out, "  %cl = load i8, ptr %clp, align 1");
                let _ = writeln!(out, "  %swp = getelementptr i8, ptr %st, i64 24");
                let _ = writeln!(out, "  %sw = load i64, ptr %swp, align 8");
                let _ = writeln!(out, "  %hl = icmp ne i64 %len, 0");
                let _ = writeln!(out, "  %hs = icmp ne i64 %sw, 0");
                let _ = writeln!(out, "  %hc = icmp ne i8 %cl, 0");
                let _ = writeln!(out, "  %r1 = or i1 %hl, %hs");
                let _ = writeln!(out, "  %rdy = or i1 %r1, %hc");
                let _ = writeln!(out, "  br i1 %rdy, label %ret_hit_disarm, label %arm_next");
                let _ = writeln!(out, "arm_next:");
                let _ = writeln!(out, "  %nk = phi i64 [ %k, %arm_loop ], [ %nk1, %arm_ok ]");
                let _ = writeln!(out, "  %ni = add i64 %i, 1");
                let _ = writeln!(out, "  %more = icmp ult i64 %ni, %p1");
                let _ = writeln!(out, "  br i1 %more, label %arm_loop, label %after_arm");
                let _ = writeln!(out, "after_arm:");
                let _ = writeln!(out, "  %none = icmp eq i64 %nk, 0");
                let _ = writeln!(out, "  br i1 %none, label %ret_all_closed, label %chk_dl");
                let _ = writeln!(out, "chk_dl:");
                let _ = writeln!(out, "  br i1 %has_dl, label %chk_dl_now, label %do_wait");
                let _ = writeln!(out, "chk_dl_now:");
                let _ = writeln!(out, "  %now0 = call i64 @slime_monotonic_now_ns()");
                let _ = writeln!(out, "  %exp0 = icmp uge i64 %now0, %p2");
                let _ = writeln!(out, "  br i1 %exp0, label %ret_to_disarm, label %do_wait");
                let _ = writeln!(out, "do_wait:");
                let _ = writeln!(out, "  %wrc = call i32 @slime_task_wait_fds(ptr %fds, ptr %evs, ptr %revs, i64 %nk, i64 %p2)");
                let _ = writeln!(out, "  %not_fib = icmp eq i32 %wrc, 1");
                let _ = writeln!(out, "  br i1 %not_fib, label %poll_prep, label %fib_done");
                let _ = writeln!(out, "poll_prep:");
                let _ = writeln!(out, "  br label %poll_fill");
                let _ = writeln!(out, "poll_fill:");
                let _ = writeln!(out, "  %pi = phi i64 [ 0, %poll_prep ], [ %pi1, %poll_fill ]");
                let _ = writeln!(out, "  %sfp = getelementptr i32, ptr %fds, i64 %pi");
                let _ = writeln!(out, "  %sfd = load i32, ptr %sfp, align 4");
                let _ = writeln!(out, "  %poff = mul i64 %pi, {pfd_stride}");
                let _ = writeln!(out, "  %pp = getelementptr i8, ptr %pfds, i64 %poff");
                if is_windows {
                    let _ = writeln!(out, "  %sfd64 = sext i32 %sfd to i64");
                    let _ = writeln!(out, "  store i64 %sfd64, ptr %pp, align 8");
                } else {
                    let _ = writeln!(out, "  store i32 %sfd, ptr %pp, align 4");
                }
                let _ = writeln!(out, "  %evp = getelementptr i8, ptr %pp, i64 {pfd_ev_off}");
                let _ = writeln!(out, "  store i16 {pfd_pollin}, ptr %evp, align 2");
                let _ = writeln!(out, "  %rvp = getelementptr i8, ptr %pp, i64 {pfd_rv_off}");
                let _ = writeln!(out, "  store i16 0, ptr %rvp, align 2");
                let _ = writeln!(out, "  %pi1 = add i64 %pi, 1");
                let _ = writeln!(out, "  %pmore = icmp ult i64 %pi1, %nk");
                let _ = writeln!(out, "  br i1 %pmore, label %poll_fill, label %poll_to");
                let _ = writeln!(out, "poll_to:");
                let _ = writeln!(out, "  br i1 %has_dl, label %poll_to_calc, label %poll_call");
                let _ = writeln!(out, "poll_to_calc:");
                let _ = writeln!(out, "  %nowp = call i64 @slime_monotonic_now_ns()");
                let _ = writeln!(out, "  %expp = icmp uge i64 %nowp, %p2");
                let _ = writeln!(out, "  br i1 %expp, label %ret_to_disarm, label %poll_ms");
                let _ = writeln!(out, "poll_ms:");
                let _ = writeln!(out, "  %rem = sub i64 %p2, %nowp");
                let _ = writeln!(out, "  %rem_r = add i64 %rem, 999999");
                let _ = writeln!(out, "  %ms64 = udiv i64 %rem_r, 1000000");
                let _ = writeln!(out, "  %big = icmp ugt i64 %ms64, 2147483647");
                let _ = writeln!(out, "  %ms_cl = select i1 %big, i64 2147483647, i64 %ms64");
                let _ = writeln!(out, "  %ms_fin = trunc i64 %ms_cl to i32");
                let _ = writeln!(out, "  br label %poll_call");
                let _ = writeln!(out, "poll_call:");
                let _ = writeln!(out, "  %tmo = phi i32 [ -1, %poll_to ], [ %ms_fin, %poll_ms ]");
                if is_windows {
                    let _ = writeln!(out, "  %nk32 = trunc i64 %nk to i32");
                    let _ = writeln!(out, "  %prc = call i32 @WSAPoll(ptr %pfds, i32 %nk32, i32 %tmo)");
                } else {
                    let _ = writeln!(out, "  %prc = call i32 @poll(ptr %pfds, i64 %nk, i32 %tmo)");
                }
                let _ = writeln!(out, "  call void @__slime_select_disarm(ptr %armed, i64 %nk)");
                let _ = writeln!(out, "  %pt0 = icmp eq i32 %prc, 0");
                let _ = writeln!(out, "  br i1 %pt0, label %ret_to, label %poll_chk");
                let _ = writeln!(out, "poll_chk:");
                let _ = writeln!(out, "  %perr = icmp slt i32 %prc, 0");
                let _ = writeln!(out, "  br i1 %perr, label %sel_loop, label %poll_scan");
                let _ = writeln!(out, "poll_scan:");
                let _ = writeln!(out, "  %si = phi i64 [ 0, %poll_chk ], [ %si1, %poll_scan_next ]");
                let _ = writeln!(out, "  %soff = mul i64 %si, {pfd_stride}");
                let _ = writeln!(out, "  %spp = getelementptr i8, ptr %pfds, i64 %soff");
                let _ = writeln!(out, "  %srvp = getelementptr i8, ptr %spp, i64 {pfd_rv_off}");
                let _ = writeln!(out, "  %srv = load i16, ptr %srvp, align 2");
                let _ = writeln!(out, "  %srdy = icmp ne i16 %srv, 0");
                let _ = writeln!(out, "  br i1 %srdy, label %ret_orig_si, label %poll_scan_next");
                let _ = writeln!(out, "poll_scan_next:");
                let _ = writeln!(out, "  %si1 = add i64 %si, 1");
                let _ = writeln!(out, "  %smore = icmp ult i64 %si1, %nk");
                let _ = writeln!(out, "  br i1 %smore, label %poll_scan, label %sel_loop");
                let _ = writeln!(out, "ret_orig_si:");
                let _ = writeln!(out, "  %so = getelementptr i32, ptr %orig, i64 %si");
                let _ = writeln!(out, "  %sres = load i32, ptr %so, align 4");
                let _ = writeln!(out, "  ret i32 %sres");
                let _ = writeln!(out, "fib_done:");
                let _ = writeln!(out, "  call void @__slime_select_disarm(ptr %armed, i64 %nk)");
                let _ = writeln!(out, "  %fto = icmp eq i32 %wrc, -2");
                let _ = writeln!(out, "  br i1 %fto, label %fib_to_or_cancel, label %fib_ok_or_err");
                let _ = writeln!(out, "fib_to_or_cancel:");
                let _ = writeln!(out, "  br i1 %has_dl, label %fib_chk_now, label %ret_cancel");
                let _ = writeln!(out, "fib_chk_now:");
                let _ = writeln!(out, "  %nowf = call i64 @slime_monotonic_now_ns()");
                let _ = writeln!(out, "  %expf = icmp uge i64 %nowf, %p2");
                let _ = writeln!(out, "  br i1 %expf, label %ret_to, label %ret_cancel");
                let _ = writeln!(out, "fib_ok_or_err:");
                let _ = writeln!(out, "  %ferr = icmp slt i32 %wrc, 0");
                let _ = writeln!(out, "  br i1 %ferr, label %ret_cancel, label %fib_scan");
                let _ = writeln!(out, "fib_scan:");
                let _ = writeln!(out, "  %fi = phi i64 [ 0, %fib_ok_or_err ], [ %fi1, %fib_scan_next ]");
                let _ = writeln!(out, "  %frp = getelementptr i16, ptr %revs, i64 %fi");
                let _ = writeln!(out, "  %frv = load i16, ptr %frp, align 2");
                let _ = writeln!(out, "  %frdy = icmp ne i16 %frv, 0");
                let _ = writeln!(out, "  br i1 %frdy, label %ret_orig_fi, label %fib_scan_next");
                let _ = writeln!(out, "fib_scan_next:");
                let _ = writeln!(out, "  %fi1 = add i64 %fi, 1");
                let _ = writeln!(out, "  %fmore = icmp ult i64 %fi1, %nk");
                let _ = writeln!(out, "  br i1 %fmore, label %fib_scan, label %sel_loop");
                let _ = writeln!(out, "ret_orig_fi:");
                let _ = writeln!(out, "  %fo = getelementptr i32, ptr %orig, i64 %fi");
                let _ = writeln!(out, "  %fres = load i32, ptr %fo, align 4");
                let _ = writeln!(out, "  ret i32 %fres");
                let _ = writeln!(out, "ret_hit_disarm:");
                let _ = writeln!(out, "  call void @__slime_select_disarm(ptr %armed, i64 %nk1)");
                let _ = writeln!(out, "  ret i32 %i32v");
                let _ = writeln!(out, "ret_to_disarm:");
                let _ = writeln!(out, "  call void @__slime_select_disarm(ptr %armed, i64 %nk)");
                let _ = writeln!(out, "  ret i32 -2");
                let _ = writeln!(out, "ret_cancel_disarm:");
                let _ = writeln!(out, "  call void @__slime_select_disarm(ptr %armed, i64 %k)");
                let _ = writeln!(out, "  ret i32 -3");
                let _ = writeln!(out, "ret_all_closed:");
                let _ = writeln!(out, "  ret i32 -1");
                let _ = writeln!(out, "ret_to:");
                let _ = writeln!(out, "  ret i32 -2");
                let _ = writeln!(out, "ret_cancel:");
                let _ = writeln!(out, "  ret i32 -3");
            }
        }
        MirIntrinsic::ChanSendWait { elem_ty } => {
            if is_wasm {
                let _ = writeln!(out, "  unreachable");
            } else {
                let (_, al) = llvm_type_size_align(m, elem_ty, target);
                let lty = llvm_type(m, elem_ty);
                let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
                let item_ptr = if abi::indirect(m, elem_ty, options).is_some() {
                    "%p1"
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %is = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %is, align {cal}");
                    "%is"
                } else {
                    let _ = writeln!(out, "  %is = alloca {lty}, align {al}");
                    let _ = writeln!(out, "  store {lty} %p1, ptr %is, align {al}");
                    "%is"
                };
                let _ = writeln!(out, "  %rc = call i32 @slime_chan_send_wait_blocking(ptr %ch, ptr {item_ptr}, i64 %p2, ptr %p3)");
                let _ = writeln!(out, "  ret i32 %rc");
            }
        }
        MirIntrinsic::NetWait { .. } => {
            if is_wasm {
                let _ = writeln!(out, "  unreachable");
            } else {
                let ready_etid = match f.param_locals().get(5).map(|p| &p.ty) {
                    Some(Type::Ref { inner, .. }) => match inner.as_ref() {
                        Type::Table(etid) => etid.0,
                        other => panic!("NetWait param 5 inner must be Table, got {other:?}"),
                    },
                    other => panic!("NetWait param 5 must be &mut Table, got {other:?}"),
                };
                let _ = writeln!(out, "  br label %nw_entry");
                let _ = writeln!(out, "nw_entry:");
                let _ = writeln!(out, "  %conns_ptr = load ptr, ptr %p1");
                let _ = writeln!(out, "  %conns_len_p = getelementptr %slime.Table, ptr %p1, i32 0, i32 1");
                let _ = writeln!(out, "  %conns_len32 = load i32, ptr %conns_len_p");
                let _ = writeln!(out, "  %conns_len = zext i32 %conns_len32 to i64");
                let _ = writeln!(out, "  %stk_buf = alloca [128 x i64], align 8");
                let _ = writeln!(out, "  %use_heap = icmp ugt i64 %conns_len, 128");
                let _ = writeln!(out, "  br i1 %use_heap, label %alloc_rb, label %have_rb");
                let _ = writeln!(out, "alloc_rb:");
                let _ = writeln!(out, "  %rbytes = mul i64 %conns_len, 8");
                let _ = writeln!(out, "  %hp_buf = call ptr @malloc(i64 %rbytes)");
                let _ = writeln!(out, "  br label %have_rb");
                let _ = writeln!(out, "have_rb:");
                let _ = writeln!(out, "  %rbuf = phi ptr [ %stk_buf, %nw_entry ], [ %hp_buf, %alloc_rb ]");
                let _ = writeln!(out, "  %kind_p = alloca i32, align 4");
                let _ = writeln!(out, "  %rcnt_p = alloca i64, align 8");
                let _ = writeln!(out, "  %ch = inttoptr i64 %p2 to ptr");
                let _ = writeln!(out, "  %rc = call i32 @slime_cap_net_wait(i64 %p0, ptr %conns_ptr, i64 %conns_len, ptr %ch, ptr @slime_chan_wake_fd, ptr @slime_chan_wake_arm, ptr @slime_chan_wake_disarm, ptr @slime_chan_recv_state, i64 %p3, ptr %kind_p, ptr %p4, ptr %rbuf, i64 %conns_len, ptr %rcnt_p, ptr %p6)");
                let _ = writeln!(out, "  %is_perm = icmp eq i32 %rc, 3");
                let _ = writeln!(out, "  %is_stale = icmp eq i32 %rc, 16");
                let _ = writeln!(out, "  %bad_rc = or i1 %is_perm, %is_stale");
                let _ = writeln!(out, "  br i1 %bad_rc, label %wait_trap, label %wait_ok");
                let _ = writeln!(out, "wait_trap:");
                let _ = writeln!(out, "  %tcode = select i1 %is_perm, i32 14, i32 4");
                let _ = writeln!(out, "  call void @__slime_trap(i32 %tcode)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "wait_ok:");
                let _ = writeln!(out, "  %kind = load i32, ptr %kind_p, align 4");
                let _ = writeln!(out, "  %is_ready = icmp eq i32 %kind, 1");
                let _ = writeln!(out, "  br i1 %is_ready, label %fill_ready, label %maybe_free");
                let _ = writeln!(out, "fill_ready:");
                let _ = writeln!(out, "  %rcnt = load i64, ptr %rcnt_p, align 8");
                let _ = writeln!(out, "  %has_any = icmp ugt i64 %rcnt, 0");
                let _ = writeln!(out, "  br i1 %has_any, label %res_ready, label %maybe_free");
                let _ = writeln!(out, "res_ready:");
                let _ = writeln!(out, "  %rcnt32 = trunc i64 %rcnt to i32");
                let _ = writeln!(out, "  call void @__slime_tbl{ready_etid}_reserve(ptr %p5, i32 %rcnt32)");
                let _ = writeln!(out, "  br label %fill_loop");
                let _ = writeln!(out, "fill_loop:");
                let _ = writeln!(out, "  %i = phi i64 [ 0, %res_ready ], [ %i1, %fill_loop ]");
                let _ = writeln!(out, "  %ep = getelementptr i64, ptr %rbuf, i64 %i");
                let _ = writeln!(out, "  %idx = load i64, ptr %ep, align 8");
                let _ = writeln!(out, "  %ins_h = call %slime.Handle @__slime_tbl{ready_etid}_insert(ptr %p5, i64 %idx)");
                let _ = writeln!(out, "  %i1 = add i64 %i, 1");
                let _ = writeln!(out, "  %more = icmp ult i64 %i1, %rcnt");
                let _ = writeln!(out, "  br i1 %more, label %fill_loop, label %maybe_free");
                let _ = writeln!(out, "maybe_free:");
                let _ = writeln!(out, "  br i1 %use_heap, label %do_free, label %done");
                let _ = writeln!(out, "do_free:");
                let _ = writeln!(out, "  call void @free(ptr %rbuf)");
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
                let _ = writeln!(out, "  ret i32 %kind");
            }
        }
        MirIntrinsic::ChanClose => {
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            if uses_wasm_sched {
                let _ = writeln!(out, "  call void @__slime_ws_chan_close(ptr %ch)");
            } else if is_wasm {
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  store i64 1, ptr %cl_p, align 8");
            } else {
                let _ = writeln!(out, "  call void @slime_chan_close(ptr %ch, i64 0)");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::ChanStat => {
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            let _ = writeln!(out, "  %is_null = icmp eq ptr %ch, null");
            let _ = writeln!(out, "  br i1 %is_null, label %trap_stale, label %chk_field");
            let _ = writeln!(out, "trap_stale:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 4)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "chk_field:");
            let _ = writeln!(out, "  %bad_f = icmp uge i64 %p1, 5");
            let _ = writeln!(out, "  br i1 %bad_f, label %trap_bad, label %read");
            let _ = writeln!(out, "trap_bad:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "read:");
            if is_wasm {
                // Header: { i64 cap (0), i64 head (8), i64 tail (16), i64 len (24), i64 closed (32), i64 elem_sz (40) }.
                let _ = writeln!(out, "  %cap = load i64, ptr %ch, align 8");
                let _ = writeln!(out, "  %len_p = getelementptr i8, ptr %ch, i64 24");
                let _ = writeln!(out, "  %len = load i64, ptr %len_p, align 8");
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %ch, i64 32");
                let _ = writeln!(out, "  %cl_raw = load i64, ptr %cl_p, align 8");
                let _ = writeln!(out, "  %cl_b = icmp ne i64 %cl_raw, 0");
                let _ = writeln!(out, "  %cl = zext i1 %cl_b to i64");
                if uses_wasm_sched {
                    let _ = writeln!(out, "  %rw_p = getelementptr i8, ptr %ch, i64 64");
                    let _ = writeln!(out, "  %rw = load i64, ptr %rw_p, align 8");
                    let _ = writeln!(out, "  %sw_p = getelementptr i8, ptr %ch, i64 72");
                    let _ = writeln!(out, "  %sw = load i64, ptr %sw_p, align 8");
                } else {
                    let _ = writeln!(out, "  %sw = add i64 0, 0");
                    let _ = writeln!(out, "  %rw = add i64 0, 0");
                }
            } else {
                // slime_chan_stats_t (64-bit): len@0, cap@8, closed(i8)@16, send_waiters@24, recv_waiters@32.
                let _ = writeln!(out, "  %st = alloca [128 x i8], align 8");
                for off in [0, 8, 16, 24, 32] {
                    let _ = writeln!(out, "  %z{off} = getelementptr i8, ptr %st, i64 {off}");
                    let _ = writeln!(out, "  store i64 0, ptr %z{off}, align 8");
                }
                let _ = writeln!(out, "  call void @slime_chan_get_stats(ptr %ch, ptr %st)");
                let _ = writeln!(out, "  %len = load i64, ptr %st, align 8");
                let _ = writeln!(out, "  %cap_p = getelementptr i8, ptr %st, i64 8");
                let _ = writeln!(out, "  %cap = load i64, ptr %cap_p, align 8");
                let _ = writeln!(out, "  %cl_p = getelementptr i8, ptr %st, i64 16");
                let _ = writeln!(out, "  %cl_raw = load i8, ptr %cl_p, align 1");
                let _ = writeln!(out, "  %cl_b = icmp ne i8 %cl_raw, 0");
                let _ = writeln!(out, "  %cl = zext i1 %cl_b to i64");
                let _ = writeln!(out, "  %sw_p = getelementptr i8, ptr %st, i64 24");
                let _ = writeln!(out, "  %sw = load i64, ptr %sw_p, align 8");
                let _ = writeln!(out, "  %rw_p = getelementptr i8, ptr %st, i64 32");
                let _ = writeln!(out, "  %rw = load i64, ptr %rw_p, align 8");
            }
            let _ = writeln!(out, "  %is0 = icmp eq i64 %p1, 0");
            let _ = writeln!(out, "  %is1 = icmp eq i64 %p1, 1");
            let _ = writeln!(out, "  %is2 = icmp eq i64 %p1, 2");
            let _ = writeln!(out, "  %is3 = icmp eq i64 %p1, 3");
            let _ = writeln!(out, "  %v34 = select i1 %is3, i64 %sw, i64 %rw");
            let _ = writeln!(out, "  %v234 = select i1 %is2, i64 %cl, i64 %v34");
            let _ = writeln!(out, "  %v1234 = select i1 %is1, i64 %cap, i64 %v234");
            let _ = writeln!(out, "  %res = select i1 %is0, i64 %len, i64 %v1234");
            let _ = writeln!(out, "  ret i64 %res");
        }
        MirIntrinsic::ChanDrop => {
            let _ = writeln!(out, "  %ch = inttoptr i64 %p0 to ptr");
            if is_wasm {
                let _ = writeln!(out, "  call void @__slime_free(ptr %ch)");
            } else {
                let _ = writeln!(out, "  call void @slime_chan_destroy(ptr %ch)");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::LockNew { elem_ty } => {
            // Wrapper: { ptr raw_lock (0), i64 holder_tid (8), i64 poison_code (16), i64 poison_meta (24), <payload at pay_off> }.
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let pay_off = slime_mir::align_up(lock_hdr, al.max(1));
            let total = pay_off.saturating_add(sz);
            let lty = llvm_type(m, elem_ty);
            let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {total})");
            if is_wasm {
                let _ = writeln!(out, "  store ptr null, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %lk = call ptr @slime_lock_create(ptr %pool, ptr @__slime_tlabel)");
                let _ = writeln!(out, "  store ptr %lk, ptr %blk, align 8");
            }
            let _ = writeln!(out, "  %tp = getelementptr i8, ptr %blk, i64 8");
            let _ = writeln!(out, "  store i64 0, ptr %tp, align 8");
            let _ = writeln!(out, "  %pp = getelementptr i8, ptr %blk, i64 16");
            let _ = writeln!(out, "  store i64 0, ptr %pp, align 8");
            let _ = writeln!(out, "  %pm = getelementptr i8, ptr %blk, i64 24");
            let _ = writeln!(out, "  store i64 0, ptr %pm, align 8");
            if uses_wasm_sched {
                let _ = writeln!(out, "  %wh = getelementptr i8, ptr %blk, i64 32");
                let _ = writeln!(out, "  store ptr null, ptr %wh, align 4");
                let _ = writeln!(out, "  %wt = getelementptr i8, ptr %blk, i64 36");
                let _ = writeln!(out, "  store ptr null, ptr %wt, align 4");
            }
            if sz > 0 {
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if abi::indirect(m, elem_ty, options).is_some() {
                    let _ = writeln!(out, "  %val = load {lty}, ptr %p0, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %cs = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p0, ptr %cs, align {cal}");
                    let _ = writeln!(out, "  %val = load {lty}, ptr %cs, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else {
                    let _ = writeln!(out, "  store {lty} %p0, ptr %pay, align {al}");
                }
            }
            let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
            let _ = writeln!(out, "  ret i64 %h");
        }
        MirIntrinsic::LockAcquire => {
            let _ = writeln!(out, "  %blk = inttoptr i64 %p0 to ptr");
            if is_wasm {
                emit_wasm_lock_acquire(out);
            } else {
                emit_lock_acquire(out, ret_hdr, &workers);
                let _ = writeln!(out, "  %tp = getelementptr i8, ptr %blk, i64 8");
                let _ = writeln!(out, "  store i64 %tid, ptr %tp, align 8");
                let _ = writeln!(out, "  call void @__slime_task_push_lock(ptr %blk, i64 %tid, ptr @__slime_lock_release_cb)");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::LockRelease => {
            let _ = writeln!(out, "  %blk = inttoptr i64 %p0 to ptr");
            let _ = writeln!(out, "  %tp = getelementptr i8, ptr %blk, i64 8");
            if uses_wasm_sched {
                let _ = writeln!(out, "  call void @__slime_ws_lock_release(ptr %blk)");
            } else if is_wasm {
                let _ = writeln!(out, "  store i64 0, ptr %tp, align 8");
            } else {
                let _ = writeln!(out, "  call void @__slime_task_pop_lock(ptr %blk)");
                let _ = writeln!(out, "  %lk = load ptr, ptr %blk, align 8");
                let _ = writeln!(out, "  %tid = load i64, ptr %tp, align 8");
                let _ = writeln!(out, "  call i1 @slime_lock_release(ptr %lk, i64 %tid)");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::LockWith { elem_ty, callback } => {
            let (_, al) = llvm_type_size_align(m, elem_ty, target);
            let pay_off = slime_mir::align_up(lock_hdr, al.max(1));
            let cb_name = &m.functions[callback.index()].name;
            let _ = writeln!(out, "  %blk = inttoptr i64 %p0 to ptr");
            if is_wasm {
                emit_wasm_lock_acquire(out);
            } else {
                emit_lock_acquire(out, ret_hdr, &workers);
            }
            let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
            let use_worker_cb = !is_wasm && workers.current.is_some() && workers.all.contains(*callback);
            let dst = if ret_hdr == "void" { "" } else { "%rv = " };
            let sret_prefix = match abi::return_abi(m, &f.ret_ty, options) {
                abi::ReturnAbi::Sret { lty, align } => format!("ptr sret({lty}) align {align} %__sret, "),
                _ => String::new(),
            };
            if use_worker_cb {
                let _ = writeln!(out, "  {dst}call {ret_hdr} @__slime.worker.{}({sret_prefix}ptr %pay, i64 %p1, ptr %worker_failed)", callback.0);
                let _ = writeln!(out, "  %wfc = load i32, ptr %worker_failed");
                let _ = writeln!(out, "  %wf_bad = icmp ne i32 %wfc, 0");
                let _ = writeln!(out, "  br i1 %wf_bad, label %lw_poison, label %lw_release");
                let _ = writeln!(out, "lw_poison:");
                let _ = writeln!(out, "  %wfc64 = zext i32 %wfc to i64");
                let _ = writeln!(out, "  store i64 %wfc64, ptr %pp, align 8");
                let _ = writeln!(out, "  %pm = getelementptr i8, ptr %blk, i64 24");
                let _ = writeln!(out, "  %pmeta = call i64 @__slime_task_current_meta(i32 %wfc)");
                let _ = writeln!(out, "  store i64 %pmeta, ptr %pm, align 8");
                let _ = writeln!(out, "  br label %lw_release");
                let _ = writeln!(out, "lw_release:");
            } else {
                if !is_wasm {
                    let _ = writeln!(out, "  call void @__slime_task_push_lock(ptr %blk, i64 %tid, ptr @__slime_lock_release_cb)");
                }
                let _ = writeln!(out, "  {dst}call {ret_hdr} @{cb_name}({sret_prefix}ptr %pay, i64 %p1)");
                if !is_wasm {
                    let _ = writeln!(out, "  call void @__slime_task_pop_lock(ptr %blk)");
                }
            }
            if uses_wasm_sched {
                let _ = writeln!(out, "  call void @__slime_ws_lock_release(ptr %blk)");
            } else if is_wasm {
                let _ = writeln!(out, "  store i64 0, ptr %tp, align 8");
            } else {
                let _ = writeln!(out, "  call i1 @slime_lock_release(ptr %lk, i64 %tid)");
            }
            if ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  ret {ret_hdr} %rv");
            }
        }
        MirIntrinsic::LockDrop => {
            let _ = writeln!(out, "  %blk = inttoptr i64 %p0 to ptr");
            if !is_wasm {
                let _ = writeln!(out, "  %lk = load ptr, ptr %blk, align 8");
                let _ = writeln!(out, "  call void @slime_lock_destroy(ptr %lk)");
            }
            let _ = writeln!(out, "  call void @__slime_free(ptr %blk)");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::TaskScopeNew => {
            if uses_wasm_sched {
                let _ = writeln!(out, "  %s = call ptr @__slime_ws_scope_new()");
                let _ = writeln!(out, "  %h = ptrtoint ptr %s to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else if is_wasm {
                let _ = writeln!(out, "  %s = call ptr @__slime_alloc(i64 8)");
                let _ = writeln!(out, "  store i32 0, ptr %s, align 4");
                let _ = writeln!(out, "  %h = ptrtoint ptr %s to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else if module_uses_task_deadlines(m) {
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %raw = call ptr @slime_task_scope_create_closed(ptr %pool)");
                let _ = writeln!(out, "  %wrap = call ptr @__slime_alloc(i64 40)");
                let _ = writeln!(out, "  store ptr %raw, ptr %wrap, align 8");
                for off in [8, 16, 24, 32] {
                    let _ = writeln!(out, "  %z{off} = getelementptr i8, ptr %wrap, i64 {off}");
                    let _ = writeln!(out, "  store i64 0, ptr %z{off}, align 8");
                }
                let _ = writeln!(out, "  %h = ptrtoint ptr %wrap to i64");
                let _ = writeln!(out, "  ret i64 %h");
            } else {
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %s = call ptr @slime_task_scope_create_closed(ptr %pool)");
                let _ = writeln!(out, "  %h = ptrtoint ptr %s to i64");
                let _ = writeln!(out, "  ret i64 %h");
            }
        }
        MirIntrinsic::TaskScopeSetLimit => {
            let _ = writeln!(out, "  %bad = icmp eq i64 %p1, 0");
            let _ = writeln!(out, "  br i1 %bad, label %trap, label %ok");
            let _ = writeln!(out, "trap:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "ok:");
            if !is_wasm {
                if module_uses_task_deadlines(m) {
                    let _ = writeln!(out, "  %wrap = inttoptr i64 %p0 to ptr");
                    let _ = writeln!(out, "  %s = load ptr, ptr %wrap, align 8");
                } else {
                    let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                }
                let _ = writeln!(out, "  br i1 %p2, label %running, label %live");
                let _ = writeln!(out, "running:");
                let _ = writeln!(out, "  %set = call i1 @slime_task_scope_set_running_limit(ptr %s, i64 %p1)");
                let _ = writeln!(out, "  br i1 %set, label %done, label %trap");
                let _ = writeln!(out, "live:");
                let _ = writeln!(out, "  call void @slime_task_scope_set_limit(ptr %s, i64 %p1)");
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::TaskScopeSetDeadline => {
            if uses_wasm_sched {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  call void @__slime_ws_scope_set_deadline(ptr %s, i64 %p1)");
            } else if is_wasm {
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
            } else {
                let _ = writeln!(out, "  %wrap = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %is_null = icmp eq ptr %wrap, null");
                let _ = writeln!(out, "  br i1 %is_null, label %trap_stale, label %chk_dup");
                let _ = writeln!(out, "trap_stale:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 4)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "chk_dup:");
                let _ = writeln!(out, "  %ws_p = getelementptr i8, ptr %wrap, i64 16");
                let _ = writeln!(out, "  %prev_ws = load ptr, ptr %ws_p, align 8");
                let _ = writeln!(out, "  %to_p = getelementptr i8, ptr %wrap, i64 32");
                let _ = writeln!(out, "  %prev_to = load atomic i64, ptr %to_p acquire, align 8");
                let _ = writeln!(out, "  %has_ws = icmp ne ptr %prev_ws, null");
                let _ = writeln!(out, "  %has_to = icmp ne i64 %prev_to, 0");
                let _ = writeln!(out, "  %is_dup = or i1 %has_ws, %has_to");
                let _ = writeln!(out, "  br i1 %is_dup, label %trap_dup, label %chk_now");
                let _ = writeln!(out, "trap_dup:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "chk_now:");
                let _ = writeln!(out, "  %now = call i64 @slime_monotonic_now_ns()");
                let _ = writeln!(out, "  %expired = icmp ule i64 %p1, %now");
                let _ = writeln!(out, "  br i1 %expired, label %fire_now, label %arm");
                let _ = writeln!(out, "fire_now:");
                let _ = writeln!(out, "  store atomic i64 1, ptr %to_p release, align 8");
                let _ = writeln!(out, "  %raw_s = load ptr, ptr %wrap, align 8");
                let _ = writeln!(out, "  call void @slime_task_scope_cancel_all(ptr %raw_s)");
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "arm:");
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %ch = call ptr @slime_chan_create_rendezvous(ptr %pool, i64 8, ptr @__slime_tlabel)");
                let _ = writeln!(out, "  %ws = call ptr @slime_task_scope_create(ptr %pool)");
                let _ = writeln!(out, "  %wctx = call ptr @__slime_alloc(i64 16)");
                let _ = writeln!(out, "  store ptr %wrap, ptr %wctx, align 8");
                let _ = writeln!(out, "  %dlp = getelementptr i8, ptr %wctx, i64 8");
                let _ = writeln!(out, "  store i64 %p1, ptr %dlp, align 8");
                let _ = writeln!(out, "  %ch_p = getelementptr i8, ptr %wrap, i64 8");
                let _ = writeln!(out, "  store ptr %ch, ptr %ch_p, align 8");
                let _ = writeln!(out, "  store ptr %ws, ptr %ws_p, align 8");
                let _ = writeln!(out, "  %wc_p = getelementptr i8, ptr %wrap, i64 24");
                let _ = writeln!(out, "  store ptr %wctx, ptr %wc_p, align 8");
                let _ = writeln!(out, "  %tid = call i64 @slime_task_scope_spawn_fiber(ptr %ws, i32 0, ptr @__slime_tlabel, ptr @__slime_scope_dl_watch, ptr %wctx)");
                let _ = writeln!(out, "  %sp_ok = icmp ne i64 %tid, 0");
                let _ = writeln!(out, "  br i1 %sp_ok, label %done, label %sp_fail");
                let _ = writeln!(out, "sp_fail:");
                let _ = writeln!(out, "  call void @slime_task_scope_destroy(ptr %ws)");
                let _ = writeln!(out, "  call void @slime_chan_destroy(ptr %ch)");
                let _ = writeln!(out, "  call void @__slime_free(ptr %wctx)");
                let _ = writeln!(out, "  store ptr null, ptr %ws_p, align 8");
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "done:");
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::TaskScopeCancel => {
            if uses_wasm_sched {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  call void @__slime_ws_scope_cancel(ptr %s)");
            } else if !is_wasm {
                let _ = writeln!(out, "  %hptr = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %is_null = icmp eq ptr %hptr, null");
                let _ = writeln!(out, "  br i1 %is_null, label %trap_stale, label %do_cancel");
                let _ = writeln!(out, "trap_stale:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 4)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "do_cancel:");
                if module_uses_task_deadlines(m) {
                    let _ = writeln!(out, "  %s = load ptr, ptr %hptr, align 8");
                    let _ = writeln!(out, "  call void @slime_task_scope_cancel_all(ptr %s)");
                } else {
                    let _ = writeln!(out, "  call void @slime_task_scope_cancel_all(ptr %hptr)");
                }
            }
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
            if let Some(plan) = wasm_coro {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %ok = call i1 @__slime_ws_scope_can_spawn(ptr %s)");
                let _ = writeln!(out, "  br i1 %ok, label %run, label %reject");
                let _ = writeln!(out, "reject:");
                let _ = writeln!(out, "  ret i64 0");
                let _ = writeln!(out, "run:");
                plan.emit_spawn_task(out, m, "%s", *task_fn, *on_cancel, "%p1", "sp");
                let _ = writeln!(out, "  %tid = ptrtoint ptr %sp_t to i64");
                let _ = writeln!(out, "  ret i64 %tid");
            } else if is_wasm {
                let tf_name = &m.functions[task_fn.index()].name;
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %prev = load i32, ptr %s, align 4");
                let _ = writeln!(out, "  %skip = icmp ne i32 %prev, 0");
                let _ = writeln!(out, "  br i1 %skip, label %reject, label %run");
                let _ = writeln!(out, "reject:");
                let _ = writeln!(out, "  ret i64 0");
                let _ = writeln!(out, "run:");
                let _ = writeln!(out, "  %rc = call i32 @{tf_name}(i64 %p1)");
                let _ = writeln!(out, "  %bad = icmp ne i32 %rc, 0");
                let _ = writeln!(out, "  br i1 %bad, label %fail, label %done");
                let _ = writeln!(out, "fail:");
                let _ = writeln!(out, "  store i32 %rc, ptr %s, align 4");
                if let Some(cf) = on_cancel {
                    let cf_name = &m.functions[cf.index()].name;
                    let _ = writeln!(out, "  call void @{cf_name}(i64 %p1)");
                }
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
                let _ = writeln!(out, "  ret i64 1");
            } else {
                if module_uses_task_deadlines(m) {
                    let _ = writeln!(out, "  %wrap = inttoptr i64 %p0 to ptr");
                    let _ = writeln!(out, "  %s = load ptr, ptr %wrap, align 8");
                } else {
                    let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                }
                let _ = writeln!(out, "  %cp = inttoptr i64 %p1 to ptr");
                let guard = discard.map_or_else(|| "null".to_string(), |_| format!("@__slime_discard_{}", f.id.0));
                let _ = writeln!(
                    out,
                    "  %tid = call i64 @slime_task_scope_spawn_fiber_guarded(ptr %s, i32 0, ptr @__slime_tlabel, ptr @__slime_task_wrap_{}, ptr %cp, ptr {guard})",
                    f.id.0
                );
                let _ = writeln!(out, "  ret i64 %tid");
            }
        }
        MirIntrinsic::TaskScopeJoin => {
            if is_wasm {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %rc = load i32, ptr %s, align 4");
                let _ = writeln!(out, "  call void @__slime_free(ptr %s)");
                let _ = writeln!(out, "  ret i32 %rc");
            } else if module_uses_task_deadlines(m) {
                let _ = writeln!(out, "  %wrap = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %s = load ptr, ptr %wrap, align 8");
                let _ = writeln!(out, "  %tt = alloca i64, align 8");
                let _ = writeln!(out, "  %tm = alloca ptr, align 8");
                let _ = writeln!(out, "  %st = call i32 @slime_task_scope_join_all(ptr %s, ptr %tt, ptr %tm, ptr null)");
                let _ = writeln!(out, "  %ws_p = getelementptr i8, ptr %wrap, i64 16");
                let _ = writeln!(out, "  %ws = load ptr, ptr %ws_p, align 8");
                let _ = writeln!(out, "  %has_ws = icmp ne ptr %ws, null");
                let _ = writeln!(out, "  br i1 %has_ws, label %join_watch, label %finish");
                let _ = writeln!(out, "join_watch:");
                let _ = writeln!(out, "  %ch_p = getelementptr i8, ptr %wrap, i64 8");
                let _ = writeln!(out, "  %ch = load ptr, ptr %ch_p, align 8");
                let _ = writeln!(out, "  call void @slime_chan_close(ptr %ch, i64 0)");
                let _ = writeln!(out, "  %wtt = alloca i64, align 8");
                let _ = writeln!(out, "  %wtm = alloca ptr, align 8");
                let _ = writeln!(out, "  call i32 @slime_task_scope_join_all(ptr %ws, ptr %wtt, ptr %wtm, ptr null)");
                let _ = writeln!(out, "  call void @slime_task_scope_destroy(ptr %ws)");
                let _ = writeln!(out, "  call void @slime_chan_destroy(ptr %ch)");
                let _ = writeln!(out, "  %wc_p = getelementptr i8, ptr %wrap, i64 24");
                let _ = writeln!(out, "  %wc = load ptr, ptr %wc_p, align 8");
                let _ = writeln!(out, "  call void @__slime_free(ptr %wc)");
                let _ = writeln!(out, "  br label %finish");
                let _ = writeln!(out, "finish:");
                let _ = writeln!(out, "  %to_p = getelementptr i8, ptr %wrap, i64 32");
                let _ = writeln!(out, "  %to = load atomic i64, ptr %to_p acquire, align 8");
                let _ = writeln!(out, "  call void @slime_task_scope_destroy(ptr %s)");
                let _ = writeln!(out, "  call void @__slime_free(ptr %wrap)");
                let _ = writeln!(out, "  %st_nz = icmp ne i32 %st, 0");
                let _ = writeln!(out, "  %to_b = icmp ne i64 %to, 0");
                let _ = writeln!(out, "  %to_rc = select i1 %to_b, i32 3, i32 0");
                let _ = writeln!(out, "  %out_rc = select i1 %st_nz, i32 %st, i32 %to_rc");
                let _ = writeln!(out, "  ret i32 %out_rc");
            } else {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %tt = alloca i64, align 8");
                let _ = writeln!(out, "  %tm = alloca ptr, align 8");
                let _ = writeln!(out, "  %st = call i32 @slime_task_scope_join_all(ptr %s, ptr %tt, ptr %tm, ptr null)");
                let _ = writeln!(out, "  call void @slime_task_scope_destroy(ptr %s)");
                let _ = writeln!(out, "  ret i32 %st");
            }
        }
        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            if is_wasm {
                let _ = writeln!(out, "  %tr = alloca i32, align 4");
                let _ = writeln!(out, "  store i32 0, ptr %tr, align 4");
                for (i, &tf) in tasks.iter().enumerate() {
                    let tf_name = &m.functions[tf.index()].name;
                    let _ = writeln!(out, "  %rc_{i} = call i32 @{tf_name}(i64 %p0)");
                    let _ = writeln!(out, "  %bad_{i} = icmp ne i32 %rc_{i}, 0");
                    let _ = writeln!(out, "  br i1 %bad_{i}, label %fail_{i}, label %ok_{i}");
                    let _ = writeln!(out, "fail_{i}:");
                    let _ = writeln!(out, "  store i32 %rc_{i}, ptr %tr, align 4");
                    for j in (0..=i).rev() {
                        if let Some(&cf) = on_cancel.get(j) {
                            let cf_name = &m.functions[cf.index()].name;
                            let _ = writeln!(out, "  call void @{cf_name}(i64 %p0)");
                        }
                    }
                    let _ = writeln!(out, "  br label %done");
                    let _ = writeln!(out, "ok_{i}:");
                }
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
                let _ = writeln!(out, "  %res = load i32, ptr %tr, align 4");
                let _ = writeln!(out, "  ret i32 %res");
            } else {
                let _ = writeln!(out, "  %sctx = alloca {{ i64, i32 }}, align 8");
                let _ = writeln!(out, "  store i64 %p0, ptr %sctx, align 8");
                let _ = writeln!(out, "  %tp = getelementptr i8, ptr %sctx, i64 8");
                let _ = writeln!(out, "  store i32 0, ptr %tp, align 4");
                let _ = writeln!(out, "  %pool = call ptr @__slime_default_pool()");
                let _ = writeln!(out, "  %s = call ptr @slime_task_scope_create_closed(ptr %pool)");
                for i in 0..tasks.len() {
                    let _ = writeln!(
                        out,
                        "  call i64 @slime_task_scope_spawn_fiber(ptr %s, i32 0, ptr @__slime_tlabel, ptr @__slime_srun_{}_{i}, ptr %sctx)",
                        f.id.0
                    );
                }
                let _ = writeln!(out, "  %tt = alloca i64, align 8");
                let _ = writeln!(out, "  %tm = alloca ptr, align 8");
                let _ = writeln!(out, "  %joined = call i32 @slime_task_scope_join_all(ptr %s, ptr %tt, ptr %tm, ptr null)");
                let _ = writeln!(out, "  call void @slime_task_scope_destroy(ptr %s)");
                let _ = writeln!(out, "  %child_rc = load i32, ptr %tp, align 4");
                let _ = writeln!(out, "  %failed = icmp ne i32 %child_rc, 0");
                let _ = writeln!(out, "  %rc = select i1 %failed, i32 %child_rc, i32 %joined");
                let _ = writeln!(out, "  %bad = icmp ne i32 %rc, 0");
                let _ = writeln!(out, "  br i1 %bad, label %unwind, label %done");
                let _ = writeln!(out, "unwind:");
                for i in (0..tasks.len()).rev() {
                    if on_cancel.get(i).is_some() {
                        let _ = writeln!(out, "  call void @__slime_srun_cancel_{}_{i}(ptr %sctx)", f.id.0);
                    }
                }
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
                let _ = writeln!(out, "  ret i32 %rc");
            }
        }
        MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge, .. } => {
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let lty = llvm_type(m, elem_ty);
            let is_indirect = abi::indirect(m, elem_ty, options).is_some();
            let _ = writeln!(out, "  %idp = alloca {lty}, align {al}");
            let _ = writeln!(out, "  %outp = alloca {lty}, align {al}");
            if is_indirect {
                let _ = writeln!(out, "  %idv = load {lty}, ptr %p3, align {al}");
                let _ = writeln!(out, "  store {lty} %idv, ptr %idp, align {al}");
            } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                let cal = abi::coerced_align(cty, al);
                let _ = writeln!(out, "  %cs = alloca {cty}, align {cal}");
                let _ = writeln!(out, "  store {cty} %p3, ptr %cs, align {cal}");
                let _ = writeln!(out, "  %idv = load {lty}, ptr %cs, align {al}");
                let _ = writeln!(out, "  store {lty} %idv, ptr %idp, align {al}");
            } else {
                let _ = writeln!(out, "  store {lty} %p3, ptr %idp, align {al}");
            }
            let ret_abi = abi::return_abi(m, elem_ty, options);
            let emit_pf_ret = |out: &mut String, tag: &str| {
                let _ = writeln!(out, "  %res{tag} = load {lty}, ptr %outp, align {al}");
                match &ret_abi {
                    abi::ReturnAbi::Sret { align, .. } => {
                        let _ = writeln!(out, "  store {lty} %res{tag}, ptr %__sret, align {align}");
                        let _ = writeln!(out, "  ret void");
                    }
                    abi::ReturnAbi::Coerced(cty) => {
                        let cal = abi::coerced_align(cty, al);
                        let _ = writeln!(out, "  %rcs{tag} = alloca {cty}, align {cal}");
                        let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %rcs{tag}, align {cal}");
                        let _ = writeln!(out, "  store {lty} %res{tag}, ptr %rcs{tag}, align {al}");
                        let _ = writeln!(out, "  %rc{tag} = load {cty}, ptr %rcs{tag}, align {cal}");
                        let _ = writeln!(out, "  ret {cty} %rc{tag}");
                    }
                    abi::ReturnAbi::Direct => {
                        let _ = writeln!(out, "  ret {ret_hdr} %res{tag}");
                    }
                }
            };
            if is_wasm {
                let _ = writeln!(out, "  %isz = icmp eq i64 %p1, 0");
                let _ = writeln!(out, "  br i1 %isz, label %empty, label %go");
                let _ = writeln!(out, "empty:");
                if is_indirect {
                    let _ = writeln!(out, "  %ev = load {lty}, ptr %p3, align {al}");
                    let _ = writeln!(out, "  ret {ret_hdr} %ev");
                } else {
                    let _ = writeln!(out, "  ret {ret_hdr} %p3");
                }
                let _ = writeln!(out, "go:");
                let _ = writeln!(out, "  %lf0 = icmp eq i64 %p2, 0");
                let _ = writeln!(out, "  %lm1 = sub i64 %p1, 1");
                let _ = writeln!(out, "  %lq = lshr i64 %lm1, 8");
                let _ = writeln!(out, "  %lauto = add i64 %lq, 1");
                let _ = writeln!(out, "  %lf = select i1 %lf0, i64 %lauto, i64 %p2");
                let _ = writeln!(
                    out,
                    "  call void @__slime_pf_rec_{}(i64 0, i64 %p1, i64 %lf, ptr %idp, i64 %p4, ptr %outp)",
                    f.id.0
                );
                let _ = writeln!(out, "  %res = load {lty}, ptr %outp, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %res");
            } else if workers.all.contains(*map_leaf) || workers.all.contains(*merge) {
                let _ = writeln!(out, "  %pf_ctx = alloca {{ i64, i32 }}, align 8");
                let _ = writeln!(out, "  store i64 %p4, ptr %pf_ctx, align 8");
                let _ = writeln!(out, "  %pf_err_p = getelementptr i8, ptr %pf_ctx, i64 8");
                let _ = writeln!(out, "  store i32 0, ptr %pf_err_p, align 4");
                let _ = writeln!(
                    out,
                    "  call i1 @slime_par_for_reduce(i64 %p0, i64 %p1, i64 %p2, i64 {}, ptr %outp, ptr %idp, ptr @__slime_pf_leaf_{}, ptr @__slime_pf_merge_{}, ptr %pf_ctx)",
                    sz.max(1),
                    f.id.0,
                    f.id.0
                );
                let _ = writeln!(out, "  %pf_ec = load i32, ptr %pf_err_p, align 4");
                let _ = writeln!(out, "  %pf_bad = icmp ne i32 %pf_ec, 0");
                let _ = writeln!(out, "  br i1 %pf_bad, label %pf_fail, label %pf_ok");
                let _ = writeln!(out, "pf_fail:");
                if workers.current.is_some() {
                    let _ = writeln!(out, "  store i32 %pf_ec, ptr %worker_failed");
                    if ret_hdr == "void" {
                        let _ = writeln!(out, "  ret void");
                    } else {
                        let _ = writeln!(out, "  ret {ret_hdr} zeroinitializer");
                    }
                } else {
                    let _ = writeln!(out, "  call void @__slime_trap(i32 %pf_ec)");
                    let _ = writeln!(out, "  unreachable");
                }
                let _ = writeln!(out, "pf_ok:");
                emit_pf_ret(out, "");
            } else {
                let _ = writeln!(out, "  %ucp = inttoptr i64 %p4 to ptr");
                let _ = writeln!(
                    out,
                    "  call i1 @slime_par_for_reduce(i64 %p0, i64 %p1, i64 %p2, i64 {}, ptr %outp, ptr %idp, ptr @__slime_pf_leaf_{}, ptr @__slime_pf_merge_{}, ptr %ucp)",
                    sz.max(1),
                    f.id.0,
                    f.id.0
                );
                emit_pf_ret(out, "");
            }
        }
        _ => return false,
    }
    true
}
