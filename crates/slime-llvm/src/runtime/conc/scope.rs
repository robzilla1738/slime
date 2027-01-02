//! LLVM IR emission for `Lock<T>`, structured `TaskScope`, and `ParForReduce`.

use std::fmt::Write as _;

use slime_mir::{Function, MirIntrinsic, Module};

use crate::emit::{abi, llvm_type, llvm_type_size_align, CodegenOptions, Target};

use super::module_uses_task_deadlines;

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

pub(super) fn emit_lock_scope_par(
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
                let _ = writeln!(out, "  store atomic i64 0, ptr %tp release, align 8");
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
            if uses_wasm_sched {
                let _ = writeln!(out, "  br i1 %p2, label %done, label %set_lim");
                let _ = writeln!(out, "set_lim:");
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %lim_p = getelementptr i8, ptr %s, i32 36");
                let _ = writeln!(out, "  %lim32 = trunc i64 %p1 to i32");
                let _ = writeln!(out, "  store i32 %lim32, ptr %lim_p, align 4");
                let _ = writeln!(out, "  br label %done");
                let _ = writeln!(out, "done:");
            } else if !is_wasm {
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
                let _ = writeln!(out, "  call void @slime_task_scope_set_dl(ptr %raw_s, i64 %p1, i1 true)");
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
                let _ = writeln!(out, "  %raw_s_arm = load ptr, ptr %wrap, align 8");
                let _ = writeln!(out, "  call void @slime_task_scope_set_dl(ptr %raw_s_arm, i64 %p1, i1 false)");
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
        MirIntrinsic::TaskScopeStat => {
            let _ = writeln!(out, "  %bad_f = icmp uge i64 %p1, 8");
            let _ = writeln!(out, "  br i1 %bad_f, label %trap_bad, label %read");
            let _ = writeln!(out, "trap_bad:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "read:");
            if uses_wasm_sched {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %v = call i64 @__slime_ws_scope_stat(ptr %s, i64 %p1)");
                let _ = writeln!(out, "  ret i64 %v");
            } else if is_wasm {
                let _ = writeln!(out, "  ret i64 0");
            } else if module_uses_task_deadlines(m) {
                let _ = writeln!(out, "  %h = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %is_z = icmp eq ptr %h, null");
                let _ = writeln!(out, "  br i1 %is_z, label %call_stat, label %unwrap");
                let _ = writeln!(out, "unwrap:");
                let _ = writeln!(out, "  %raw = load ptr, ptr %h, align 8");
                let _ = writeln!(out, "  br label %call_stat");
                let _ = writeln!(out, "call_stat:");
                let _ = writeln!(out, "  %s = phi ptr [ null, %read ], [ %raw, %unwrap ]");
                let _ = writeln!(out, "  %v = call i64 @slime_task_scope_stat(ptr %s, i64 %p1)");
                let _ = writeln!(out, "  ret i64 %v");
            } else {
                let _ = writeln!(out, "  %s = inttoptr i64 %p0 to ptr");
                let _ = writeln!(out, "  %v = call i64 @slime_task_scope_stat(ptr %s, i64 %p1)");
                let _ = writeln!(out, "  ret i64 %v");
            }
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
                let native_bytes = workers.coro.and_then(|p| p.root_frame_bytes(*task_fn));
                if let Some(frame_bytes) = native_bytes {
                    if discard.is_some() {
                        let _ = writeln!(
                            out,
                            "  %tid = call i64 @slime_task_scope_spawn_guarded(ptr %s, i32 {frame_bytes}, ptr @__slime_tlabel, ptr @__slime_ntask_wrap_{}, ptr %cp, ptr @__slime_discard_{})",
                            f.id.0, f.id.0
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "  %tid = call i64 @slime_task_scope_spawn(ptr %s, i32 {frame_bytes}, ptr @__slime_tlabel, ptr @__slime_ntask_wrap_{}, ptr %cp)",
                            f.id.0
                        );
                    }
                } else {
                    let guard = discard.map_or_else(|| "null".to_string(), |_| format!("@__slime_discard_{}", f.id.0));
                    let _ = writeln!(
                        out,
                        "  %tid = call i64 @slime_task_scope_spawn_fiber_guarded(ptr %s, i32 0, ptr @__slime_tlabel, ptr @__slime_task_wrap_{}, ptr %cp, ptr {guard})",
                        f.id.0
                    );
                }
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
                for (i, &tf) in tasks.iter().enumerate() {
                    if let Some(frame_bytes) = workers.coro.and_then(|p| p.root_frame_bytes(tf)) {
                        let _ = writeln!(
                            out,
                            "  call i64 @slime_task_scope_spawn(ptr %s, i32 {frame_bytes}, ptr @__slime_tlabel, ptr @__slime_nsrun_{}_{i}, ptr %sctx)",
                            f.id.0
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "  call i64 @slime_task_scope_spawn_fiber(ptr %s, i32 0, ptr @__slime_tlabel, ptr @__slime_srun_{}_{i}, ptr %sctx)",
                            f.id.0
                        );
                    }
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
                super::fork_gpu::emit_call_if_eligible(
                    out,
                    m,
                    options,
                    *map_leaf,
                    *merge,
                    workers.current.is_some(),
                    ret_hdr,
                    |out| {
                        let _ = writeln!(out, "  %fg_idv = load {lty}, ptr %idp, align {al}");
                        let _ = writeln!(out, "  store {lty} %fg_idv, ptr %outp, align {al}");
                        emit_pf_ret(out, "_gpu");
                    },
                );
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
                super::fork_gpu::emit_call_if_eligible(
                    out,
                    m,
                    options,
                    *map_leaf,
                    *merge,
                    workers.current.is_some(),
                    ret_hdr,
                    |out| {
                        let _ = writeln!(out, "  %fg_idv = load {lty}, ptr %idp, align {al}");
                        let _ = writeln!(out, "  store {lty} %fg_idv, ptr %outp, align {al}");
                        emit_pf_ret(out, "_gpu");
                    },
                );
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
