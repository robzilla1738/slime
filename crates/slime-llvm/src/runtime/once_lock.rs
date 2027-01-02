//! LLVM IR emission for dynamic `OnceLock<T>` handles and `FatPtrClone`.

use std::fmt::Write as _;

use slime_mir::{Function, MirIntrinsic, Module, Type};

use crate::emit::{abi, llvm_type, llvm_type_size_align, CodegenOptions, Target};

fn extract_handle(out: &mut String, m: &Module, param_ty: &Type, options: &CodegenOptions) -> &'static str {
    if abi::coerced_param(m, param_ty, options) == Some("i64") {
        return "%p0";
    }
    let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, param_ty));
    "%h"
}

fn ret_handle(
    out: &mut String,
    m: &Module,
    ret_ty: &Type,
    ret_hdr: &str,
    options: &CodegenOptions,
    handle: &str,
) {
    if matches!(abi::return_abi(m, ret_ty, options), abi::ReturnAbi::Coerced("i64")) {
        let _ = writeln!(out, "  ret i64 {handle}");
    } else {
        let _ = writeln!(out, "  %res = insertvalue {ret_hdr} undef, i64 {handle}, 0");
        let _ = writeln!(out, "  ret {ret_hdr} %res");
    }
}

fn emit_extract_fat(out: &mut String, m: &Module, param_ty: &Type, options: &CodegenOptions) {
    if abi::indirect(m, param_ty, options).is_some() {
        let _ = writeln!(out, "  %dw = load i64, ptr %p0, align 8");
        let _ = writeln!(out, "  %vtp = getelementptr inbounds i8, ptr %p0, i64 8");
        let _ = writeln!(out, "  %vt = load i64, ptr %vtp, align 8");
    } else {
        let fat_lty = llvm_type(m, param_ty);
        let _ = writeln!(out, "  %dw = extractvalue {fat_lty} %p0, 0");
        let _ = writeln!(out, "  %vt = extractvalue {fat_lty} %p0, 1");
    }
}

fn emit_ret_fat(
    out: &mut String,
    m: &Module,
    ret_ty: &Type,
    ret_hdr: &str,
    options: &CodegenOptions,
    data_val: &str,
    vt_val: &str,
) {
    match abi::return_abi(m, ret_ty, options) {
        abi::ReturnAbi::Sret { .. } => {
            let _ = writeln!(out, "  store i64 {data_val}, ptr %__sret, align 8");
            let _ = writeln!(out, "  %svtp = getelementptr inbounds i8, ptr %__sret, i64 8");
            let _ = writeln!(out, "  store i64 {vt_val}, ptr %svtp, align 8");
            let _ = writeln!(out, "  ret void");
        }
        abi::ReturnAbi::Coerced(cty) if cty.starts_with('[') || cty.starts_with('{') => {
            let _ = writeln!(out, "  %f0 = insertvalue {cty} undef, i64 {data_val}, 0");
            let _ = writeln!(out, "  %f1 = insertvalue {cty} %f0, i64 {vt_val}, 1");
            let _ = writeln!(out, "  ret {cty} %f1");
        }
        _ => {
            let _ = writeln!(out, "  %f0 = insertvalue {ret_hdr} undef, i64 {data_val}, 0");
            let _ = writeln!(out, "  %f1 = insertvalue {ret_hdr} %f0, i64 {vt_val}, 1");
            let _ = writeln!(out, "  ret {ret_hdr} %f1");
        }
    }
}

// Layout: { i64 state (0), i64 refcount (8), <payload at align_up(16, al)> }.
pub(crate) fn emit_once_lock_or_fat_clone(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    intr: &MirIntrinsic,
    ret_hdr: &str,
) -> bool {
    let target = options.target;
    let is_wasm = target == Target::Wasm32;
    match intr {
        MirIntrinsic::OnceLockNew { elem_ty, .. } => {
            let (sz, al) = llvm_type_size_align(m, elem_ty, target);
            let pay_off = slime_mir::align_up(16, al.max(1));
            let total = pay_off.saturating_add(sz);
            let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {total})");
            let _ = writeln!(out, "  store i64 0, ptr %blk, align 8");
            let _ = writeln!(out, "  %rcp = getelementptr inbounds i8, ptr %blk, i64 8");
            let _ = writeln!(out, "  store i64 1, ptr %rcp, align 8");
            let _ = writeln!(out, "  %h = ptrtoint ptr %blk to i64");
            ret_handle(out, m, &f.ret_ty, ret_hdr, options, "%h");
            true
        }
        MirIntrinsic::OnceLockClone { .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let _ = writeln!(out, "  %rcp = getelementptr inbounds i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %old = load i64, ptr %rcp, align 8");
                let _ = writeln!(out, "  %new = add i64 %old, 1");
                let _ = writeln!(out, "  store i64 %new, ptr %rcp, align 8");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw add ptr %rcp, i64 1 monotonic, align 8");
            }
            ret_handle(out, m, &f.ret_ty, ret_hdr, options, h);
            true
        }
        MirIntrinsic::OnceLockDrop { elem_ty, drop_fn, .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let _ = writeln!(out, "  %rcp = getelementptr inbounds i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %old = load i64, ptr %rcp, align 8");
                let _ = writeln!(out, "  %new = sub i64 %old, 1");
                let _ = writeln!(out, "  store i64 %new, ptr %rcp, align 8");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw sub ptr %rcp, i64 1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  %last = icmp eq i64 %old, 1");
            let _ = writeln!(out, "  br i1 %last, label %free_cell, label %done");
            let _ = writeln!(out, "free_cell:");
            if let Some(df) = drop_fn {
                let (_, al) = llvm_type_size_align(m, elem_ty, target);
                let pay_off = slime_mir::align_up(16, al.max(1));
                let st_load = if is_wasm {
                    "load i64, ptr %blk, align 8"
                } else {
                    "load atomic i64, ptr %blk acquire, align 8"
                };
                let _ = writeln!(out, "  %st = {st_load}");
                let _ = writeln!(out, "  %ready = icmp eq i64 %st, 2");
                let _ = writeln!(out, "  br i1 %ready, label %do_drop, label %do_free");
                let _ = writeln!(out, "do_drop:");
                let _ = writeln!(out, "  %pay = getelementptr inbounds i8, ptr %blk, i64 {pay_off}");
                let _ = writeln!(out, "  call void @{}(ptr %pay)", m.functions[df.index()].name);
                let _ = writeln!(out, "  br label %do_free");
                let _ = writeln!(out, "do_free:");
            }
            let _ = writeln!(out, "  call void @__slime_free(ptr %blk)");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
            true
        }
        MirIntrinsic::OnceLockIsInit { .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %s = load i64, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %s = load atomic i64, ptr %blk acquire, align 8");
            }
            let _ = writeln!(out, "  %r = icmp eq i64 %s, 2");
            let _ = writeln!(out, "  ret i1 %r");
            true
        }
        MirIntrinsic::OnceLockBegin { .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %s = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %is_ready = icmp eq i64 %s, 2");
                let _ = writeln!(out, "  br i1 %is_ready, label %ready, label %check_reent");
                let _ = writeln!(out, "check_reent:");
                let _ = writeln!(out, "  %is_init = icmp eq i64 %s, 1");
                let _ = writeln!(out, "  br i1 %is_init, label %reent, label %won");
                let _ = writeln!(out, "reent:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "won:");
                let _ = writeln!(out, "  store i64 1, ptr %blk, align 8");
                let _ = writeln!(out, "  ret i32 1");
                let _ = writeln!(out, "ready:");
                let _ = writeln!(out, "  ret i32 0");
            } else {
                let _ = writeln!(out, "  %s0 = load atomic i64, ptr %blk acquire, align 8");
                let _ = writeln!(out, "  %r0 = icmp eq i64 %s0, 2");
                let _ = writeln!(out, "  br i1 %r0, label %ready, label %slow");
                let _ = writeln!(out, "slow:");
                let _ = writeln!(out, "  %tid_p = ptrtoint ptr @__slime_once_tid to i64");
                let _ = writeln!(out, "  %me = or i64 %tid_p, 1");
                let _ = writeln!(out, "  br label %retry");
                let _ = writeln!(out, "retry:");
                let _ = writeln!(out, "  %cx = cmpxchg ptr %blk, i64 0, i64 %me acq_rel acquire, align 8");
                let _ = writeln!(out, "  %won = extractvalue {{ i64, i1 }} %cx, 1");
                let _ = writeln!(out, "  br i1 %won, label %do_init, label %lost");
                let _ = writeln!(out, "lost:");
                let _ = writeln!(out, "  %old = extractvalue {{ i64, i1 }} %cx, 0");
                let _ = writeln!(out, "  %lr = icmp eq i64 %old, 2");
                let _ = writeln!(out, "  br i1 %lr, label %ready, label %check_reent");
                let _ = writeln!(out, "check_reent:");
                let _ = writeln!(out, "  %is_me = icmp eq i64 %old, %me");
                let _ = writeln!(out, "  br i1 %is_me, label %reent, label %spin");
                let _ = writeln!(out, "reent:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "spin:");
                if !options.native_triple.contains("windows") {
                    let _ = writeln!(out, "  %yk = call i32 @sched_yield()");
                } else {
                    let _ = writeln!(out, "  fence seq_cst");
                }
                let _ = writeln!(out, "  %ws = load atomic i64, ptr %blk acquire, align 8");
                let _ = writeln!(out, "  %wr = icmp eq i64 %ws, 2");
                let _ = writeln!(out, "  br i1 %wr, label %ready, label %retry");
                let _ = writeln!(out, "do_init:");
                let _ = writeln!(out, "  call void @__slime_task_push_cleanup(ptr @__slime_once_abort_cb, ptr %blk)");
                let _ = writeln!(out, "  ret i32 1");
                let _ = writeln!(out, "ready:");
                let _ = writeln!(out, "  ret i32 0");
            }
            true
        }
        MirIntrinsic::OnceLockCommit { elem_ty, .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let (sz, raw_al) = llvm_type_size_align(m, elem_ty, target);
            let al = raw_al.max(1);
            let pay_off = slime_mir::align_up(16, al);
            if sz > 0 {
                let lty = llvm_type(m, elem_ty);
                let _ = writeln!(out, "  %pay = getelementptr inbounds i8, ptr %blk, i64 {pay_off}");
                if abi::indirect(m, elem_ty, options).is_some() {
                    let _ = writeln!(out, "  %val = load {lty}, ptr %p1, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %cs = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} %p1, ptr %cs, align {cal}");
                    let _ = writeln!(out, "  %val = load {lty}, ptr %cs, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else {
                    let _ = writeln!(out, "  store {lty} %p1, ptr %pay, align {al}");
                }
            }
            if is_wasm {
                let _ = writeln!(out, "  store i64 2, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  store atomic i64 2, ptr %blk release, align 8");
                let _ = writeln!(out, "  call void @__slime_task_pop_cleanup()");
            }
            let _ = writeln!(out, "  ret void");
            true
        }
        MirIntrinsic::OnceLockAbort { .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  store i64 0, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  store atomic i64 0, ptr %blk release, align 8");
                let _ = writeln!(out, "  call void @__slime_task_pop_cleanup()");
            }
            let _ = writeln!(out, "  ret void");
            true
        }
        MirIntrinsic::OnceLockRead { elem_ty, .. } => {
            let h = extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let (_, raw_al) = llvm_type_size_align(m, elem_ty, target);
            let al = raw_al.max(1);
            let pay_off = slime_mir::align_up(16, al);
            let st_load = if is_wasm {
                "load i64, ptr %blk, align 8"
            } else {
                "load atomic i64, ptr %blk acquire, align 8"
            };
            let _ = writeln!(out, "  %s = {st_load}");
            let _ = writeln!(out, "  %ok = icmp eq i64 %s, 2");
            let _ = writeln!(out, "  br i1 %ok, label %ready, label %bad");
            let _ = writeln!(out, "bad:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "ready:");
            let _ = writeln!(out, "  %pay = getelementptr inbounds i8, ptr %blk, i64 {pay_off}");
            let lty = llvm_type(m, elem_ty);
            let ret_is_ref = matches!(f.ret_ty, Type::Ref { .. });
            if ret_is_ref {
                let _ = writeln!(out, "  ret ptr %pay");
            } else if lty == "{}" {
                let _ = writeln!(out, "  ret void");
            } else if let abi::ReturnAbi::Sret { lty: slty, align: sal } = abi::return_abi(m, elem_ty, options) {
                let _ = writeln!(out, "  %ov = load {slty}, ptr %pay, align {sal}");
                let _ = writeln!(out, "  store {slty} %ov, ptr %__sret, align {sal}");
                let _ = writeln!(out, "  ret void");
            } else if ret_hdr != lty {
                let _ = writeln!(out, "  %ov = load {lty}, ptr %pay, align {al}");
                let _ = writeln!(out, "  %oc = alloca {ret_hdr}, align {al}");
                let _ = writeln!(out, "  store {ret_hdr} zeroinitializer, ptr %oc, align {al}");
                let _ = writeln!(out, "  store {lty} %ov, ptr %oc, align {al}");
                let _ = writeln!(out, "  %or = load {ret_hdr}, ptr %oc, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %or");
            } else {
                let _ = writeln!(out, "  %ov = load {ret_hdr}, ptr %pay, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %ov");
            }
            true
        }
        MirIntrinsic::FatPtrClone { .. } => {
            emit_extract_fat(out, m, &f.locals[0].ty, options);
            let copy_vts: Vec<_> = m
                .vtables
                .iter()
                .filter(|vt| m.copy_env_vtables.contains(&vt.id))
                .collect();
            let _ = write!(out, "  switch i64 %vt, label %bad_vt [");
            for vt in &copy_vts {
                let _ = write!(out, " i64 {}, label %vt_{}", vt.id.0, vt.id.0);
            }
            let _ = writeln!(out, " ]");
            let _ = writeln!(out, "bad_vt:");
            let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
            let _ = writeln!(out, "  unreachable");
            for vt in &copy_vts {
                let (sz, al) = llvm_type_size_align(m, &vt.concrete_ty, target);
                let lty = llvm_type(m, &vt.concrete_ty);
                let al = al.max(1);
                let _ = writeln!(out, "vt_{}:", vt.id.0);
                let _ = writeln!(out, "  %is_z = icmp eq i64 %dw, 0");
                let _ = writeln!(out, "  br i1 %is_z, label %zero_{}, label %copy_{}", vt.id.0, vt.id.0);
                let _ = writeln!(out, "zero_{}:", vt.id.0);
                emit_ret_fat(out, m, &f.ret_ty, ret_hdr, options, "0", "%vt");
                let _ = writeln!(out, "copy_{}:", vt.id.0);
                let _ = writeln!(out, "  %np_{} = call ptr @__slime_alloc(i64 {sz})", vt.id.0);
                if sz > 0 {
                    let _ = writeln!(out, "  %sp_{} = inttoptr i64 %dw to ptr", vt.id.0);
                    let _ = writeln!(out, "  %cp_{} = load {lty}, ptr %sp_{}, align {al}", vt.id.0, vt.id.0);
                    let _ = writeln!(out, "  store {lty} %cp_{}, ptr %np_{}, align {al}", vt.id.0, vt.id.0);
                }
                let _ = writeln!(out, "  %nw_{} = ptrtoint ptr %np_{} to i64", vt.id.0, vt.id.0);
                emit_ret_fat(out, m, &f.ret_ty, ret_hdr, options, &format!("%nw_{}", vt.id.0), "%vt");
            }
            true
        }
        _ => false,
    }
}
