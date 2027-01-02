use super::super::*;

#[derive(Clone, Copy)]
pub(crate) struct IntrinsicWorkers<'a> {
    pub(crate) current: Option<&'a task_failure::Workers>,
    pub(crate) all: &'a task_failure::Workers,
    pub(crate) coro: Option<&'a wasm_coro::CoroPlan>,
}

fn emit_extract_handle(out: &mut String, m: &Module, param_ty: &Type, options: &CodegenOptions) -> &'static str {
    if abi::coerced_param(m, param_ty, options) == Some("i64") {
        return "%p0";
    }
    let _ = writeln!(out, "  %h = extractvalue {} %p0, 0", llvm_type(m, param_ty));
    "%h"
}

fn emit_ret_handle(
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

fn emit_extract_fat_ptr(out: &mut String, m: &Module, param_ty: &Type, options: &CodegenOptions) {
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

pub(crate) fn emit_intrinsic_function(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    intr: &slime_mir::MirIntrinsic,
    ret_hdr: &str,
    workers: IntrinsicWorkers<'_>,
) {
    use slime_mir::MirIntrinsic;
    let target = options.target;
    let is_wasm = target == Target::Wasm32;
    if conc::emit_conc_intrinsic(out, m, f, options, intr, ret_hdr, workers)
        || crate::runtime::once_lock::emit_once_lock_or_fat_clone(out, m, f, options, intr, ret_hdr)
    {
        let _ = writeln!(out, "}}\n");
        return;
    }
    match intr {
        MirIntrinsic::HandleSlot { op, tag } => {
            crate::runtime::handles::emit_exchange(out, m, f, target, *op, *tag);
        }
        MirIntrinsic::FAsinF32 | MirIntrinsic::FAcosF32 | MirIntrinsic::FAsinF64 | MirIntrinsic::FAcosF64 => {
            let (name, single, ty) = match intr {
                MirIntrinsic::FAsinF32 => ("asin", true, "float"),
                MirIntrinsic::FAcosF32 => ("acos", true, "float"),
                MirIntrinsic::FAsinF64 => ("asin", false, "double"),
                _ => ("acos", false, "double"),
            };
            let symbol = math_symbol(target, name, single);
            let ff = if f.is_fast_math { " fast" } else { "" };
            let _ = writeln!(out, "  %r = call{ff} {ty} @{symbol}({ty} %p0)");
            let _ = writeln!(out, "  ret {ty} %r");
        }
        MirIntrinsic::SecretMarkBuf => {
            let _ = writeln!(out, "  %sp = getelementptr %slime.Buffer, ptr %p0, i32 0, i32 4");
            let _ = writeln!(out, "  store i32 1, ptr %sp");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
            let ext = &m.extern_fns[extern_id.index()];
            let ext_ret_abi = abi::return_abi(m, &ext.ret, options);
            let ext_ret_lty = llvm_type(m, &ext.ret);
            let ext_ret_hdr = abi::return_header(&ext_ret_abi, &ext_ret_lty);
            let mut call_args = Vec::with_capacity(ext_modes.len() + 1);
            if let abi::ReturnAbi::Sret { lty, align } = &ext_ret_abi {
                call_args.push(format!("ptr sret({lty}) align {align} %__sret"));
            }
            let mut ext_param_abi = abi::Parameters::new(m, options, &ext.ret);
            let mut scalar_writebacks: Vec<(usize, u32, bool)> = Vec::new();
            for (i, (l, mode)) in f.param_locals().iter().zip(ext_modes.iter()).enumerate() {
                if matches!(l.ty, Type::Unit) {
                    continue;
                }
                let p_mode = ext_param_abi.next(m, &ext.params[i], options);
                let target_lty = abi::argument_type(m, &ext.params[i], options, &p_mode);
                match mode {
                    slime_mir::ExternArgMode::Slice { .. } => {
                        let ptr_tmp = if abi::indirect(m, &l.ty, options).is_some() {
                            let hdr = format!("%ehdr{i}");
                            let _ = writeln!(out, "  {hdr} = load %slime.Slice, ptr %p{i}");
                            let p = format!("%eptr{i}");
                            let _ = writeln!(out, "  {p} = extractvalue %slime.Slice {hdr}, 0");
                            p
                        } else {
                            let p = format!("%eptr{i}");
                            let _ = writeln!(out, "  {p} = extractvalue %slime.Slice %p{i}, 0");
                            p
                        };
                        if target_lty == "ptr" {
                            call_args.push(format!("ptr {ptr_tmp}"));
                        } else {
                            let iv = format!("%eint{i}");
                            let _ = writeln!(out, "  {iv} = ptrtoint ptr {ptr_tmp} to {target_lty}");
                            call_args.push(format!("{target_lty} {iv}"));
                        }
                    }
                    slime_mir::ExternArgMode::ScalarRef { mutable, narrow_bits, signed, .. } => {
                        let pass_ptr = if let Some(bits) = narrow_bits {
                            let align = bits / 8;
                            let slot = format!("%eslot{i}");
                            let _ = writeln!(out, "  {slot} = alloca i{bits}, align {align}");
                            let _ = writeln!(out, "  %ew{i} = load i32, ptr %p{i}");
                            let _ = writeln!(out, "  %en{i} = trunc i32 %ew{i} to i{bits}");
                            let _ = writeln!(out, "  store i{bits} %en{i}, ptr {slot}, align {align}");
                            if *mutable {
                                scalar_writebacks.push((i, *bits, *signed));
                            }
                            slot
                        } else {
                            format!("%p{i}")
                        };
                        if target_lty == "ptr" {
                            call_args.push(format!("ptr {pass_ptr}"));
                        } else {
                            let iv = format!("%eint{i}");
                            let _ = writeln!(out, "  {iv} = ptrtoint ptr {pass_ptr} to {target_lty}");
                            call_args.push(format!("{target_lty} {iv}"));
                        }
                    }
                    slime_mir::ExternArgMode::Direct => {
                        call_args.push(format!("{target_lty} %p{i}"));
                    }
                }
            }
            if ext_ret_hdr == "void" {
                let _ = writeln!(out, "  call void @{}({})", ext.symbol, call_args.join(", "));
            } else {
                let _ = writeln!(out, "  %rv = call {ext_ret_hdr} @{}({})", ext.symbol, call_args.join(", "));
            }
            for (i, bits, signed) in scalar_writebacks {
                let align = bits / 8;
                let ext_op = if signed { "sext" } else { "zext" };
                let _ = writeln!(out, "  %eo{i} = load i{bits}, ptr %eslot{i}, align {align}");
                let _ = writeln!(out, "  %ex{i} = {ext_op} i{bits} %eo{i} to i32");
                let _ = writeln!(out, "  store i32 %ex{i}, ptr %p{i}");
            }
            if ext_ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  ret {ext_ret_hdr} %rv");
            }
        }
        MirIntrinsic::SharedNew { inner_ty, .. } => {
            let (sz, al) = llvm_type_size_align(m, inner_ty, target);
            let pay_off = slime_mir::align_up(16, al.max(1));
            let total = pay_off.saturating_add(sz);
            let lty = llvm_type(m, inner_ty);
            let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {total})");
            let _ = writeln!(out, "  store i64 1, ptr %blk, align 8");
            let _ = writeln!(out, "  %wptr = getelementptr i8, ptr %blk, i64 8");
            let _ = writeln!(out, "  store i64 1, ptr %wptr, align 8");
            if sz > 0 {
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if abi::indirect(m, inner_ty, options).is_some() {
                    let _ = writeln!(out, "  %val = load {lty}, ptr %p0, align {al}");
                    let _ = writeln!(out, "  store {lty} %val, ptr %pay, align {al}");
                } else if let Some(cty) = abi::coerced_param(m, inner_ty, options) {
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
            emit_ret_handle(out, m, &f.ret_ty, ret_hdr, options, "%h");
        }
        MirIntrinsic::SharedClone { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %c0 = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %c1 = add i64 %c0, 1");
                let _ = writeln!(out, "  store i64 %c1, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %old = atomicrmw add ptr %blk, i64 1 monotonic, align 8");
            }
            let _ = writeln!(out, "  ret {ret_hdr} %p0");
        }
        MirIntrinsic::SharedGet { inner_ty, .. } => {
            let ret_lty = llvm_type(m, &f.ret_ty);
            if ret_lty == "{}" {
                let _ = writeln!(out, "  ret void");
            } else {
                let (_, al) = llvm_type_size_align(m, inner_ty, target);
                let pay_off = slime_mir::align_up(16, al.max(1));
                let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
                let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if matches!(f.ret_ty, Type::Ref { .. }) {
                    let _ = writeln!(out, "  ret {ret_hdr} %pay");
                } else {
                    let lty = llvm_type(m, inner_ty);
                    let _ = writeln!(out, "  %val = load {lty}, ptr %pay, align {al}");
                    match abi::return_abi(m, &f.ret_ty, options) {
                        abi::ReturnAbi::Sret { align, .. } => {
                            let _ = writeln!(out, "  store {lty} %val, ptr %__sret, align {align}");
                            let _ = writeln!(out, "  ret void");
                        }
                        abi::ReturnAbi::Coerced(cty) => {
                            let cal = abi::coerced_align(cty, al);
                            let _ = writeln!(out, "  %rcs = alloca {cty}, align {cal}");
                            let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %rcs, align {cal}");
                            let _ = writeln!(out, "  store {lty} %val, ptr %rcs, align {al}");
                            let _ = writeln!(out, "  %rcv = load {cty}, ptr %rcs, align {cal}");
                            let _ = writeln!(out, "  ret {cty} %rcv");
                        }
                        abi::ReturnAbi::Direct => {
                            let _ = writeln!(out, "  ret {ret_hdr} %val");
                        }
                    }
                }
            }
        }
        MirIntrinsic::VmSteps => out.push_str("  ret i64 0\n"),
        MirIntrinsic::BufferCopies => {
            out.push_str("  %copies = load i64, ptr @__slime_buffer_copies, align 8\n  ret i64 %copies\n");
        }
        MirIntrinsic::HeapBytes => {
            out.push_str("  %bytes = load i64, ptr @__slime_heap_bytes, align 8\n  ret i64 %bytes\n");
        }
        MirIntrinsic::HeapAllocs => {
            let load = if is_wasm { "load i64, ptr @__slime_heap_events" }
                       else { "load atomic i64, ptr @__slime_heap_events monotonic" };
            let _ = writeln!(out, "  %events = {load}, align 8");
            let _ = writeln!(out, "  ret i64 %events");
        }
        MirIntrinsic::SharedRefCount { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %rc = load i64, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %rc = load atomic i64, ptr %blk acquire, align 8");
            }
            let _ = writeln!(out, "  ret i64 %rc");
        }
        MirIntrinsic::SharedDrop { inner_ty, drop_fn, .. } => {
            let (_, al) = llvm_type_size_align(m, inner_ty, target);
            let pay_off = slime_mir::align_up(16, al.max(1));
            let lty = llvm_type(m, inner_ty);
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %prev = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %next = sub i64 %prev, 1");
                let _ = writeln!(out, "  store i64 %next, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %prev = atomicrmw sub ptr %blk, i64 1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  %last = icmp eq i64 %prev, 1");
            let _ = writeln!(out, "  br i1 %last, label %drop_pay, label %done");
            let _ = writeln!(out, "drop_pay:");
            if let Some(df) = *drop_fn {
                let df_fn = &m.functions[df.index()];
                let _ = writeln!(out, "  %pay = getelementptr i8, ptr %blk, i64 {pay_off}");
                if matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }))
                    || abi::indirect(m, inner_ty, options).is_some()
                {
                    let _ = writeln!(out, "  call void @{}(ptr %pay)", df_fn.name);
                } else if let Some(cty) = abi::coerced_param(m, inner_ty, options) {
                    let cal = abi::coerced_align(cty, al);
                    let _ = writeln!(out, "  %dcs = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %dcs, align {cal}");
                    let _ = writeln!(out, "  %pval = load {lty}, ptr %pay, align {al}");
                    let _ = writeln!(out, "  store {lty} %pval, ptr %dcs, align {al}");
                    let _ = writeln!(out, "  %pcv = load {cty}, ptr %dcs, align {cal}");
                    let _ = writeln!(out, "  call void @{}({cty} %pcv)", df_fn.name);
                } else {
                    let _ = writeln!(out, "  %pval = load {lty}, ptr %pay, align {al}");
                    let _ = writeln!(out, "  call void @{}({lty} %pval)", df_fn.name);
                }
            }
            let _ = writeln!(out, "  %wptr = getelementptr i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %wprev = load i64, ptr %wptr, align 8");
                let _ = writeln!(out, "  %wnext = sub i64 %wprev, 1");
                let _ = writeln!(out, "  store i64 %wnext, ptr %wptr, align 8");
            } else {
                let _ = writeln!(out, "  %wprev = atomicrmw sub ptr %wptr, i64 1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  %wlast = icmp eq i64 %wprev, 1");
            let _ = writeln!(out, "  br i1 %wlast, label %free_blk, label %done");
            let _ = writeln!(out, "free_blk:");
            let _ = writeln!(out, "  call void @__slime_free(ptr %blk)");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::WeakDowngrade { .. } | MirIntrinsic::WeakClone { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let _ = writeln!(out, "  %wptr = getelementptr i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %w0 = load i64, ptr %wptr, align 8");
                let _ = writeln!(out, "  %w1 = add i64 %w0, 1");
                let _ = writeln!(out, "  store i64 %w1, ptr %wptr, align 8");
            } else {
                let _ = writeln!(out, "  %wold = atomicrmw add ptr %wptr, i64 1 monotonic, align 8");
            }
            emit_ret_handle(out, m, &f.ret_ty, ret_hdr, options, h);
        }
        MirIntrinsic::WeakUpgrade { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %s0 = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %dead = icmp eq i64 %s0, 0");
                let _ = writeln!(out, "  br i1 %dead, label %none, label %win");
                let _ = writeln!(out, "win:");
                let _ = writeln!(out, "  %s1 = add i64 %s0, 1");
                let _ = writeln!(out, "  store i64 %s1, ptr %blk, align 8");
                let _ = writeln!(out, "  ret i64 {h}");
                let _ = writeln!(out, "none:");
                let _ = writeln!(out, "  ret i64 0");
            } else {
                let _ = writeln!(out, "  br label %entry");
                let _ = writeln!(out, "entry:");
                let _ = writeln!(out, "  %s_init = load atomic i64, ptr %blk monotonic, align 8");
                let _ = writeln!(out, "  br label %loop");
                let _ = writeln!(out, "loop:");
                let _ = writeln!(out, "  %cur = phi i64 [ %s_init, %entry ], [ %old, %retry ]");
                let _ = writeln!(out, "  %dead = icmp eq i64 %cur, 0");
                let _ = writeln!(out, "  br i1 %dead, label %none, label %try_inc");
                let _ = writeln!(out, "try_inc:");
                let _ = writeln!(out, "  %next = add i64 %cur, 1");
                let _ = writeln!(out, "  %cx = cmpxchg ptr %blk, i64 %cur, i64 %next acq_rel monotonic, align 8");
                let _ = writeln!(out, "  %old = extractvalue {{ i64, i1 }} %cx, 0");
                let _ = writeln!(out, "  %ok = extractvalue {{ i64, i1 }} %cx, 1");
                let _ = writeln!(out, "  br i1 %ok, label %win, label %retry");
                let _ = writeln!(out, "retry:");
                let _ = writeln!(out, "  br label %loop");
                let _ = writeln!(out, "win:");
                let _ = writeln!(out, "  ret i64 {h}");
                let _ = writeln!(out, "none:");
                let _ = writeln!(out, "  ret i64 0");
            }
        }
        MirIntrinsic::WeakStrongCount { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            if is_wasm {
                let _ = writeln!(out, "  %rc = load i64, ptr %blk, align 8");
            } else {
                let _ = writeln!(out, "  %rc = load atomic i64, ptr %blk acquire, align 8");
            }
            let _ = writeln!(out, "  ret i64 %rc");
        }
        MirIntrinsic::WeakWeakCount { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let _ = writeln!(out, "  %wptr = getelementptr i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %sc = load i64, ptr %blk, align 8");
                let _ = writeln!(out, "  %wc = load i64, ptr %wptr, align 8");
            } else {
                let _ = writeln!(out, "  %sc = load atomic i64, ptr %blk acquire, align 8");
                let _ = writeln!(out, "  %wc = load atomic i64, ptr %wptr acquire, align 8");
            }
            let _ = writeln!(out, "  %has_s = icmp ugt i64 %sc, 0");
            let _ = writeln!(out, "  %has_w = icmp ugt i64 %wc, 0");
            let _ = writeln!(out, "  %sub = and i1 %has_s, %has_w");
            let _ = writeln!(out, "  %wm1 = sub i64 %wc, 1");
            let _ = writeln!(out, "  %res = select i1 %sub, i64 %wm1, i64 %wc");
            let _ = writeln!(out, "  ret i64 %res");
        }
        MirIntrinsic::WeakDrop { .. } => {
            let h = emit_extract_handle(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %blk = inttoptr i64 {h} to ptr");
            let _ = writeln!(out, "  %wptr = getelementptr i8, ptr %blk, i64 8");
            if is_wasm {
                let _ = writeln!(out, "  %prev = load i64, ptr %wptr, align 8");
                let _ = writeln!(out, "  %next = sub i64 %prev, 1");
                let _ = writeln!(out, "  store i64 %next, ptr %wptr, align 8");
            } else {
                let _ = writeln!(out, "  %prev = atomicrmw sub ptr %wptr, i64 1 acq_rel, align 8");
            }
            let _ = writeln!(out, "  %last = icmp eq i64 %prev, 1");
            let _ = writeln!(out, "  br i1 %last, label %free_blk, label %done");
            let _ = writeln!(out, "free_blk:");
            let _ = writeln!(out, "  call void @__slime_free(ptr %blk)");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
        }
        MirIntrinsic::FatPtrMake { vtable, data_ty, owned, .. } => {
            let is_zst_nodrop = matches!(data_ty, Type::Struct(sid) if m.structs[sid.index()].fields.is_empty())
                && m.vtables.get(vtable.index()).is_some_and(|v| v.drop_fn.is_none());
            let word = if *owned && is_zst_nodrop {
                "0"
            } else if *owned {
                let (sz, al) = llvm_type_size_align(m, data_ty, target);
                let alloc_sz = sz.max(8);
                let lty = llvm_type(m, data_ty);
                let _ = writeln!(out, "  %blk = call ptr @__slime_alloc(i64 {alloc_sz})");
                if sz > 0 {
                    if abi::indirect(m, data_ty, options).is_some() {
                        let _ = writeln!(out, "  %val = load {lty}, ptr %p0, align {al}");
                        let _ = writeln!(out, "  store {lty} %val, ptr %blk, align {al}");
                    } else if let Some(cty) = abi::coerced_param(m, data_ty, options) {
                        let cal = abi::coerced_align(cty, al);
                        let _ = writeln!(out, "  %cs = alloca {cty}, align {cal}");
                        let _ = writeln!(out, "  store {cty} %p0, ptr %cs, align {cal}");
                        let _ = writeln!(out, "  %val = load {lty}, ptr %cs, align {al}");
                        let _ = writeln!(out, "  store {lty} %val, ptr %blk, align {al}");
                    } else {
                        let _ = writeln!(out, "  store {lty} %p0, ptr %blk, align {al}");
                    }
                }
                let _ = writeln!(out, "  %dw = ptrtoint ptr %blk to i64");
                "%dw"
            } else {
                let _ = writeln!(out, "  %dw = ptrtoint ptr %p0 to i64");
                "%dw"
            };
            if let abi::ReturnAbi::Sret { align, .. } = abi::return_abi(m, &f.ret_ty, options) {
                let _ = writeln!(out, "  store i64 {word}, ptr %__sret, align {align}");
                let _ = writeln!(out, "  %fvp = getelementptr inbounds i8, ptr %__sret, i64 8");
                let _ = writeln!(out, "  store i64 {}, ptr %fvp, align {align}", vtable.0);
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  %f0 = insertvalue {ret_hdr} undef, i64 {word}, 0");
                let _ = writeln!(out, "  %f1 = insertvalue {ret_hdr} %f0, i64 {}, 1", vtable.0);
                let _ = writeln!(out, "  ret {ret_hdr} %f1");
            }
        }
        MirIntrinsic::FatPtrCall { fat_struct, method_index, consumes } => {
            let owned = m.fat_ptr_structs.get(fat_struct).is_some_and(|d| d.owned);
            emit_extract_fat_ptr(out, m, &f.locals[0].ty, options);
            let _ = writeln!(out, "  %dptr = inttoptr i64 %dw to ptr");
            let candidates: Vec<_> = m
                .vtables
                .iter()
                .filter_map(|vt| vt.methods.get(*method_index as usize).map(|&mf| (vt, mf)))
                .collect();
            let _ = write!(out, "  switch i64 %vt, label %bad_vt [");
            for (vt, _) in &candidates {
                let _ = write!(out, " i64 {}, label %vt_{}", vt.id.0, vt.id.0);
            }
            let _ = writeln!(out, " ]");
            let mut phi_arms = Vec::new();
            for (vt, mf) in &candidates {
                let mf_fn = &m.functions[mf.index()];
                let wants_ref = matches!(mf_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                let c_lty = llvm_type(m, &vt.concrete_ty);
                let (_, c_al) = llvm_type_size_align(m, &vt.concrete_ty, target);
                let _ = writeln!(out, "vt_{}:", vt.id.0);
                let mut call_args = Vec::with_capacity(f.param_count + 1);
                if let abi::ReturnAbi::Sret { lty, align } = abi::return_abi(m, &f.ret_ty, options) {
                    call_args.push(format!("ptr sret({lty}) align {align} %__sret"));
                }
                if wants_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                    call_args.push("ptr %dptr".to_owned());
                } else if let Some(cty) = abi::coerced_param(m, &vt.concrete_ty, options) {
                    let cal = abi::coerced_align(cty, c_al);
                    let _ = writeln!(out, "  %dcs_{} = alloca {cty}, align {cal}", vt.id.0);
                    let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %dcs_{}, align {cal}", vt.id.0);
                    let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                    let _ = writeln!(out, "  store {c_lty} %dv_{}, ptr %dcs_{}, align {c_al}", vt.id.0, vt.id.0);
                    let _ = writeln!(out, "  %dc_{} = load {cty}, ptr %dcs_{}, align {cal}", vt.id.0, vt.id.0);
                    call_args.push(format!("{cty} %dc_{}", vt.id.0));
                } else {
                    let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                    call_args.push(format!("{c_lty} %dv_{}", vt.id.0));
                }
                abi::method_arguments(out, m, options, f, mf_fn, vt.id.0, &mut call_args);
                // A consumed closure must release its environment on both paths.
                // Its caller checks the flag after this dispatch stub returns.
                let method = if workers.current.is_some_and(|w| w.contains(*mf)) {
                    call_args.push("ptr %worker_failed".to_owned());
                    format!("__slime.worker.{mf}")
                } else {
                    mf_fn.name.clone()
                };
                if ret_hdr == "void" {
                    let _ = writeln!(out, "  call void @{method}({})", call_args.join(", "));
                } else {
                    let _ = writeln!(
                        out,
                        "  %rv_{} = call {ret_hdr} @{method}({})",
                        vt.id.0,
                        call_args.join(", ")
                    );
                    phi_arms.push(format!("[ %rv_{}, %vt_{} ]", vt.id.0, vt.id.0));
                }
                if *consumes && owned {
                    let _ = writeln!(out, "  %nn_{} = icmp ne i64 %dw, 0", vt.id.0);
                    let _ = writeln!(out, "  br i1 %nn_{}, label %free_{}, label %done", vt.id.0, vt.id.0);
                    let _ = writeln!(out, "free_{}:", vt.id.0);
                    if wants_ref {
                        if let Some(df) = vt.drop_fn {
                            let df_fn = &m.functions[df.index()];
                            let df_ref = matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                            if df_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                                let _ = writeln!(out, "  call void @{}(ptr %dptr)", df_fn.name);
                            } else if let Some(cty) = abi::coerced_param(m, &vt.concrete_ty, options) {
                                let cal = abi::coerced_align(cty, c_al);
                                let _ = writeln!(out, "  %ddcs_{} = alloca {cty}, align {cal}", vt.id.0);
                                let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %ddcs_{}, align {cal}", vt.id.0);
                                let _ = writeln!(out, "  %dd_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                                let _ = writeln!(out, "  store {c_lty} %dd_{}, ptr %ddcs_{}, align {c_al}", vt.id.0, vt.id.0);
                                let _ = writeln!(out, "  %ddc_{} = load {cty}, ptr %ddcs_{}, align {cal}", vt.id.0, vt.id.0);
                                let _ = writeln!(out, "  call void @{}({cty} %ddc_{})", df_fn.name, vt.id.0);
                            } else {
                                let _ = writeln!(out, "  %dd_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                                let _ = writeln!(out, "  call void @{}({c_lty} %dd_{})", df_fn.name, vt.id.0);
                            }
                        }
                    }
                    let _ = writeln!(out, "  call void @__slime_free(ptr %dptr)");
                    if ret_hdr != "void" {
                        phi_arms.push(format!("[ %rv_{}, %free_{} ]", vt.id.0, vt.id.0));
                    }
                }
                let _ = writeln!(out, "  br label %done");
            }
            let _ = writeln!(out, "bad_vt:");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "done:");
            if ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else {
                let _ = writeln!(out, "  %out = phi {ret_hdr} {}", phi_arms.join(", "));
                let _ = writeln!(out, "  ret {ret_hdr} %out");
            }
        }
        MirIntrinsic::OnceGet { id, init_fn, elem_ty, .. } => {
            let init_name = &m.functions[init_fn.index()].name;
            let lty = llvm_type(m, elem_ty);
            let (_, raw_al) = llvm_type_size_align(m, elem_ty, target);
            let al = raw_al.max(1);
            let ret_is_ref = matches!(f.ret_ty, Type::Ref { .. });
            let init_abi = abi::return_abi(m, elem_ty, options);
            let init_hdr = abi::return_header(&init_abi, &lty);
            let is_wasm = target == Target::Wasm32;
            if is_wasm {
                let _ = writeln!(out, "  %s = load i64, ptr @__slime_once_state_{id}, align 8");
                let _ = writeln!(out, "  %is_ready = icmp eq i64 %s, 2");
                let _ = writeln!(out, "  br i1 %is_ready, label %ready, label %check_reent");
                let _ = writeln!(out, "check_reent:");
                let _ = writeln!(out, "  %is_init = icmp eq i64 %s, 1");
                let _ = writeln!(out, "  br i1 %is_init, label %reent, label %do_init");
                let _ = writeln!(out, "reent:");
                let _ = writeln!(out, "  call void @__slime_trap(i32 5)");
                let _ = writeln!(out, "  unreachable");
                let _ = writeln!(out, "do_init:");
                let _ = writeln!(out, "  store i64 1, ptr @__slime_once_state_{id}, align 8");
            } else {
                let _ = writeln!(out, "  %s0 = load atomic i64, ptr @__slime_once_state_{id} acquire, align 8");
                let _ = writeln!(out, "  %r0 = icmp eq i64 %s0, 2");
                let _ = writeln!(out, "  br i1 %r0, label %ready, label %slow");
                let _ = writeln!(out, "slow:");
                let _ = writeln!(out, "  %tid_p = ptrtoint ptr @__slime_once_tid to i64");
                let _ = writeln!(out, "  %me = or i64 %tid_p, 1");
                let _ = writeln!(out, "  br label %retry");
                let _ = writeln!(out, "retry:");
                let _ = writeln!(out, "  %cx = cmpxchg ptr @__slime_once_state_{id}, i64 0, i64 %me acq_rel acquire, align 8");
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
                let _ = writeln!(out, "  %ws = load atomic i64, ptr @__slime_once_state_{id} acquire, align 8");
                let _ = writeln!(out, "  %wr = icmp eq i64 %ws, 2");
                let _ = writeln!(out, "  br i1 %wr, label %ready, label %retry");
                let _ = writeln!(out, "do_init:");
            }
            if lty == "{}" {
                let _ = writeln!(out, "  call void @{init_name}()");
            } else if let abi::ReturnAbi::Sret { lty: slty, align: sal } = init_abi {
                let _ = writeln!(out, "  call void @{init_name}(ptr sret({slty}) align {sal} @__slime_once_val_{id})");
            } else if init_hdr != lty {
                let _ = writeln!(out, "  %iv = call {init_hdr} @{init_name}()");
                let _ = writeln!(out, "  %ic = alloca {init_hdr}, align {al}");
                let _ = writeln!(out, "  store {init_hdr} %iv, ptr %ic, align {al}");
                let _ = writeln!(out, "  %il = load {lty}, ptr %ic, align {al}");
                let _ = writeln!(out, "  store {lty} %il, ptr @__slime_once_val_{id}, align {al}");
            } else {
                let _ = writeln!(out, "  %iv = call {init_hdr} @{init_name}()");
                let _ = writeln!(out, "  store {init_hdr} %iv, ptr @__slime_once_val_{id}, align {al}");
            }
            if is_wasm {
                let _ = writeln!(out, "  store i64 2, ptr @__slime_once_state_{id}, align 8");
            } else {
                let _ = writeln!(out, "  store atomic i64 2, ptr @__slime_once_state_{id} release, align 8");
            }
            let _ = writeln!(out, "  br label %ready");
            let _ = writeln!(out, "ready:");
            if ret_is_ref {
                let _ = writeln!(out, "  ret ptr @__slime_once_val_{id}");
            } else if ret_hdr == "void" {
                let _ = writeln!(out, "  ret void");
            } else if let abi::ReturnAbi::Sret { align: sal, .. } = abi::return_abi(m, &f.ret_ty, options) {
                let _ = writeln!(out, "  %ov = load {lty}, ptr @__slime_once_val_{id}, align {al}");
                let _ = writeln!(out, "  store {lty} %ov, ptr %__sret, align {sal}");
                let _ = writeln!(out, "  ret void");
            } else if ret_hdr != lty {
                let _ = writeln!(out, "  %ov = load {lty}, ptr @__slime_once_val_{id}, align {al}");
                let _ = writeln!(out, "  %oc = alloca {ret_hdr}, align {al}");
                let _ = writeln!(out, "  store {ret_hdr} zeroinitializer, ptr %oc, align {al}");
                let _ = writeln!(out, "  store {lty} %ov, ptr %oc, align {al}");
                let _ = writeln!(out, "  %or = load {ret_hdr}, ptr %oc, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %or");
            } else {
                let _ = writeln!(out, "  %ov = load {ret_hdr}, ptr @__slime_once_val_{id}, align {al}");
                let _ = writeln!(out, "  ret {ret_hdr} %ov");
            }
        }
        MirIntrinsic::FatPtrDrop { fat_struct } => {
            let owned = m.fat_ptr_structs.get(fat_struct).is_some_and(|d| d.owned);
            if !owned {
                let _ = writeln!(out, "  ret void");
            } else {
                emit_extract_fat_ptr(out, m, &f.locals[0].ty, options);
                let _ = writeln!(out, "  %dptr = inttoptr i64 %dw to ptr");
                let _ = writeln!(out, "  %is_null = icmp eq i64 %dw, 0");
                let _ = writeln!(out, "  br i1 %is_null, label %null_done, label %check_vt");
                let _ = writeln!(out, "null_done:");
                let _ = writeln!(out, "  ret void");
                let _ = writeln!(out, "check_vt:");
                let drops: Vec<_> = m
                    .vtables
                    .iter()
                    .filter_map(|vt| vt.drop_fn.map(|df| (vt, df)))
                    .collect();
                let _ = write!(out, "  switch i64 %vt, label %do_free [");
                for (vt, _) in &drops {
                    let _ = write!(out, " i64 {}, label %vt_{}", vt.id.0, vt.id.0);
                }
                let _ = writeln!(out, " ]");
                for (vt, df) in &drops {
                    let df_fn = &m.functions[df.index()];
                    let c_lty = llvm_type(m, &vt.concrete_ty);
                    let (_, c_al) = llvm_type_size_align(m, &vt.concrete_ty, target);
                    let _ = writeln!(out, "vt_{}:", vt.id.0);
                    let df_ref = matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                    if df_ref || abi::indirect(m, &vt.concrete_ty, options).is_some() {
                        let _ = writeln!(out, "  call void @{}(ptr %dptr)", df_fn.name);
                    } else if let Some(cty) = abi::coerced_param(m, &vt.concrete_ty, options) {
                        let cal = abi::coerced_align(cty, c_al);
                        let _ = writeln!(out, "  %dcs_{} = alloca {cty}, align {cal}", vt.id.0);
                        let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %dcs_{}, align {cal}", vt.id.0);
                        let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                        let _ = writeln!(out, "  store {c_lty} %dv_{}, ptr %dcs_{}, align {c_al}", vt.id.0, vt.id.0);
                        let _ = writeln!(out, "  %dc_{} = load {cty}, ptr %dcs_{}, align {cal}", vt.id.0, vt.id.0);
                        let _ = writeln!(out, "  call void @{}({cty} %dc_{})", df_fn.name, vt.id.0);
                    } else {
                        let _ = writeln!(out, "  %dv_{} = load {c_lty}, ptr %dptr, align {c_al}", vt.id.0);
                        let _ = writeln!(out, "  call void @{}({c_lty} %dv_{})", df_fn.name, vt.id.0);
                    }
                    let _ = writeln!(out, "  br label %do_free");
                }
                let _ = writeln!(out, "do_free:");
                let _ = writeln!(out, "  call void @__slime_free(ptr %dptr)");
                let _ = writeln!(out, "  ret void");
            }
        }
        _ => {}
    }
    let _ = writeln!(out, "}}\n");
}
