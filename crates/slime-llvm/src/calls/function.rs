use super::super::*;

pub(crate) fn is_small_inline_hint(f: &Function) -> bool {
    let mut stmts = 0usize;
    for b in &f.blocks {
        stmts += b.stmts.len();
        if matches!(b.terminator, Terminator::Call { .. }) {
            return false;
        }
    }
    f.blocks.len() <= 20 && stmts <= 80
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_function(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    tbaa: &mut crate::tbaa::Tbaa,
    fn_facts: Option<&crate::facts::proved::FnFacts>,
    attr_group: usize,
    slice_checks: &mut std::collections::BTreeSet<(u32, u32)>,
    pending_retain_fns: &mut Vec<String>,
    sroa_enum_rets: &std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
    layouts: &SoaLayouts,
    force_inline: bool,
    mut debug: Option<&mut DebugInfo<'_>>,
    func_table_id: u32,
    trap_table: &mut TrapTable,
    sources: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
    trap_msgs: Option<&mut TrapMsgs>,
    worker: Option<&task_failure::Workers>,
    all_workers: &task_failure::Workers,
    coro_plan: Option<&wasm_coro::CoroPlan>,
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
    depth_plan: &slime_mir::CallDepthPlan,
    frame_bytes: u64,
    track_stack: bool,
    pgo_gen: Option<&profile::instrument::PgoGenPlan>,
    pgo_use: Option<&profile::apply::PgoApply>,
) -> Result<(), CodegenError> {
    let ret_abi = abi::return_abi(m, &f.ret_ty, options);
    let ret_lty = llvm_type(m, &f.ret_ty);
    let ret_hdr = match sroa_enum_rets.get(&f.id) {
        Some(&(_, words)) => sroa_enum_ret_ty(words),
        None => abi::return_header(&ret_abi, &ret_lty),
    };
    let mut params = abi::signature_with_facts(m, f, options, fn_facts);
    let uwtable = if options.target == Target::Native && options.native_triple.contains("windows") {
        " uwtable(sync)"
    } else {
        ""
    };

    if let Some(eid) = f.extern_c {
        let ext = &m.extern_fns[eid.index()];
        if ext.symbol == f.name {
            return Ok(());
        }
        let ext_ret_abi = abi::return_abi(m, &ext.ret, options);
        let ext_ret_lty = llvm_type(m, &ext.ret);
        let ext_ret = abi::return_header(&ext_ret_abi, &ext_ret_lty);
        let mut call_args = Vec::new();
        if let abi::ReturnAbi::Sret { lty, align } = &ext_ret_abi {
            call_args.push(format!("ptr sret({lty}) align {align} %__sret"));
        }
        let mut ext_params = abi::Parameters::new(m, options, &ext.ret);
        for (i, l) in f.param_locals().iter().enumerate() {
            if matches!(l.ty, Type::Unit) {
                continue;
            }
            let mode = ext_params.next(m, &l.ty, options);
            let arg_ty = abi::argument_type(m, &l.ty, options, &mode);
            call_args.push(format!("{arg_ty} %p{i}"));
        }
        let _ = writeln!(
            out,
            "define internal {ret_hdr} @{}({}) nounwind{uwtable} #0 {{",
            f.name,
            params.join(", ")
        );
        if ext_ret == "void" {
            let _ = writeln!(out, "  call void @{}({})", ext.symbol, call_args.join(", "));
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(
                out,
                "  %rv = call {ext_ret} @{}({})",
                ext.symbol,
                call_args.join(", ")
            );
            let _ = writeln!(out, "  ret {ext_ret} %rv");
        }
        let _ = writeln!(out, "}}\n");
        return Ok(());
    }
    let worker_name;
    let name = if worker.is_some() {
        params.push("ptr %worker_failed".to_owned());
        worker_name = format!("__slime.worker.{}", f.id.0);
        &worker_name
    } else {
        &f.name
    };
    if let Some(intr) = &f.intrinsic {
        let _ = writeln!(out, "define internal {ret_hdr} @{name}({}) nounwind{uwtable} #0 {{", params.join(", "));
        let workers = IntrinsicWorkers { current: worker, all: all_workers, coro: coro_plan };
        emit_intrinsic_function(out, m, f, options, intr, ret_hdr, workers);
        return Ok(());
    }

    let is_exported = f.is_pub
        || f.name == "main"
        || m.entry_points.contains(&f.id)
        || options.wasm_exports.contains(&f.name);
    let linkage = if !is_exported || worker.is_some() {
        "internal "
    } else {
        ""
    };
    let annotation = match &mut debug {
        Some(info) => info.begin_function(m, f)?,
        None => String::new(),
    };
    let default_small = !is_exported
        && debug.is_none()
        && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3)
        && is_small_inline_hint(f);
    let (inline_attr, section_attr, prof_attr) = if force_inline {
        (" alwaysinline", "", String::new())
    } else if f.name.starts_with("__slime.float_fmt.") {
        // One shared formatter body; keep it out of caller loops and call sites.
        (" noinline", "", String::new())
    } else if let Some(pgo) = pgo_use {
        let ia = pgo.inline_attr(f, is_exported, debug.is_some(), default_small);
        let sa = if options.target == Target::Native && worker.is_none() {
            pgo.section_attr(&f.name, &options.native_triple)
        } else {
            ""
        };
        let pa = pgo.entry_prof_attr(&f.name);
        (ia, sa, pa)
    } else if default_small {
        (" inlinehint", "", String::new())
    } else {
        ("", "", String::new())
    };
    let _ = writeln!(
        out,
        "define {}{} @{}({}) nounwind{uwtable}{inline_attr} #{attr_group}{section_attr}{annotation}{prof_attr} {{",
        linkage,
        ret_hdr,
        name,
        params.join(", ")
    );
    let _ = writeln!(out, "entry_allocas:");
    let folded = if debug.is_none()
        && options.trap_mode != TrapMode::TrapSite
        && options.opt_level == OptLevel::O3
        && is_aarch64_native(options)
    {
        wrapping_fold::rewrite(f)
    } else {
        None
    };
    let f = folded.as_ref().unwrap_or(f);
    let elided = if debug.is_none() && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3) {
        overflow_elide::rewrite(f)
    } else {
        None
    };
    let f = elided.as_ref().unwrap_or(f);
    // Register per-parameter `!alias.scope` / `!noalias` metadata nodes on `tbaa`
    // before borrowing `tbaa` immutably inside `FnEmitter`.
    if let Some(ff) = fn_facts {
        ff.install_alias_scopes(tbaa, debug.as_deref_mut());
    } else {
        tbaa.clear_active_alias_scopes();
    }
    let cleanup = worker.map(|w| w.cleanup(m, f));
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
    em.worker = cleanup.as_ref();
    em.fault_inject = fault_inject;
    em.record_files = record_files;
    em.pgo_gen = pgo_gen;
    em.pgo_use = pgo_use;
    let metered = m.has_function_budgets();
    // Outlining introduces a second body. Meter the original MIR only.
    let loop_plans = if !metered && worker.is_none()
        && debug.is_none()
        && em.pgo_gen.is_none()
        && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3)
    {
        em.slice_dom.loop_plans.clone()
    } else {
        Vec::new()
    };
    for plan in &loop_plans {
        em.preheader_redirects.insert((plan.preheader, plan.header));
        em.cloned_loop_blocks.extend(plan.blocks.iter().copied());
    }
    for l in &f.locals {
        let shape = em.view_shapes[l.id.index()].as_ref();
        let lty = shaped_storage_type(m, &l.ty, shape);
        if lty != "{}" {
            let (_, al) = shaped_storage_layout(m, &l.ty, options.target, shape);
            let _ = writeln!(em.out, "  %l{} = alloca {}, align {}", l.id.0, lty, al.max(1));
        }
    }
    if let Some(info) = &mut debug { info.declare_locals(m, f, &em.view_shapes, &mut em.out); }
    let mut params = abi::Parameters::new(m, options, &f.ret_ty);
    for (i, local) in f.param_locals().iter().enumerate() {
        let lty = llvm_type(m, &local.ty);
        let mode = params.next(m, &local.ty, options);
        if lty != "{}" {
            match mode {
                abi::ParamAbi::StackSlice if native_slice_ref(&local.ty, options.target) => {
                    let _ = writeln!(em.out, "  store ptr %p{i}, ptr %l{i}");
                }
                abi::ParamAbi::StackSlice => {
                    let _ = writeln!(em.out, "  %slice{i} = load %slime.Slice, ptr %p{i}");
                    let _ = writeln!(em.out, "  store %slime.Slice %slice{i}, ptr %l{i}");
                }
                abi::ParamAbi::Indirect(_) if native_slice_ref(&local.ty, options.target) => {
                    let descriptor = view::header(m, &local.ty);
                    let _ = writeln!(em.out, "  %slice{i} = alloca {descriptor}, align 8");
                    let _ = writeln!(em.out, "  %slhdr{i} = load {descriptor}, ptr %p{i}, align 8");
                    let _ = writeln!(em.out, "  store {descriptor} %slhdr{i}, ptr %slice{i}, align 8");
                    let _ = writeln!(em.out, "  store ptr %slice{i}, ptr %l{i}");
                }
                abi::ParamAbi::Indirect(_) => {
                    if is_large_copy_type(m, &local.ty, options.target)
                        && em.place_narrow_shape(&Place::local(local.id)).is_none()
                    {
                        em.emit_copy_type(&format!("%l{i}"), &format!("%p{i}"), &local.ty, None, false);
                    } else {
                        let loaded = em.next_tmp();
                        let _ = writeln!(em.out, "  {} = load {}, ptr %p{}", loaded, lty, i);
                        em.store_place(&Place::local(local.id), &format!("%l{i}"), &local.ty, &loaded);
                    }
                }
                abi::ParamAbi::Coerced(cty) => {
                    let (_, al) = llvm_type_size_align(m, &local.ty, options.target);
                    let cal = abi::coerced_align(cty, al);
                    let loaded = abi::emit_coerce_from_abi(
                        &mut em.out,
                        &mut || {
                            let id = em.tmp;
                            em.tmp += 1;
                            format!("%t{id}")
                        },
                        cty,
                        &format!("%p{i}"),
                        &lty,
                        cal,
                    );
                    em.store_place(&Place::local(local.id), &format!("%l{i}"), &local.ty, &loaded);
                }
                abi::ParamAbi::Direct if native_slice_ref(&local.ty, options.target) => {
                    let descriptor = view::header(m, &local.ty);
                    let _ = writeln!(em.out, "  %slice{i} = alloca {descriptor}");
                    let _ = writeln!(em.out, "  store {descriptor} %p{i}, ptr %slice{i}");
                    let _ = writeln!(em.out, "  store ptr %slice{i}, ptr %l{i}");
                }
                abi::ParamAbi::Direct => {
                    em.store_place(&Place::local(local.id), &format!("%l{i}"), &local.ty, &format!("%p{i}"));
                }
            }
        }
    }
    if options.trap_mode == TrapMode::TrapSite {
        em.saved_depth = Some("%__slime_saved_depth".to_string());
        let _ = writeln!(em.out, "  %__slime_saved_depth = call i32 @__slime_frame_push(i32 {func_table_id})");
        let _ = writeln!(em.out, "  %__slime_depth_ok = icmp ult i32 %__slime_saved_depth, {}", slime_mir::DEFAULT_MAX_CALL_DEPTH);
        let _ = writeln!(
            em.out,
            "  br i1 %__slime_depth_ok, label %__slime_entry_ok, label %__slime_depth_bad{}",
            tbaa.cold_trap_false()
        );
        let _ = writeln!(em.out, "__slime_depth_bad:");
        let _ = writeln!(em.out, "  %__slime_depth_64 = zext i32 %__slime_saved_depth to i64");
        em.cur_span = f.span;
        em.emit_trap_ops(
            TrapCode::OutOfMemory,
            TrapOperandKind::CallDepth,
            "%__slime_depth_64",
            &slime_mir::DEFAULT_MAX_CALL_DEPTH.to_string(),
            "",
            &f.name,
        );
        let _ = writeln!(em.out, "__slime_entry_ok:");
        let (_, tracked) = crate::limits::emit_entry_guards(
            &mut em.out,
            options,
            worker.is_some(),
            false,
            false,
            frame_bytes,
            track_stack,
            &tbaa.cold_trap_false(),
        );
        em.tracked_stack_bytes = tracked;
    } else {
        let is_leaf = crate::limits::is_call_free_leaf(f);
        let (saved, tracked) = crate::limits::emit_entry_guards(
            &mut em.out,
            options,
            worker.is_some(),
            depth_plan.needs_check(f.id),
            is_leaf,
            frame_bytes,
            track_stack,
            &tbaa.cold_trap_false(),
        );
        em.saved_depth = saved;
        em.tracked_stack_bytes = tracked;
    }
    if let Some(limit) = f.step_budget {
        let _ = writeln!(em.out, "  %step_parent = load i64, ptr @__slime_steps_remaining, align 8");
        let _ = writeln!(em.out, "  %step_tighter = icmp ult i64 %step_parent, {limit}");
        let _ = writeln!(em.out, "  %step_start = select i1 %step_tighter, i64 %step_parent, i64 {limit}");
        let _ = writeln!(em.out, "  store i64 %step_start, ptr @__slime_steps_remaining, align 8");
    }
    if let Some(pg) = em.pgo_gen {
        let param_tys: Vec<Type> = f.param_locals().iter().map(|l| l.ty.clone()).collect();
        pg.emit_fn_entry(&mut em.out, f.id.0, &param_tys);
    }
    let _ = writeln!(em.out, "  br label %bb{}", f.entry_block.0);

    let mut outlined_plans = Vec::with_capacity(loop_plans.len());
    let mut outlined_blocks = std::collections::HashSet::new();
    for plan in &loop_plans {
        let info = em.try_outline_slow_loop(plan)?;
        if info.is_some() {
            outlined_blocks.extend(plan.blocks.iter().copied());
        }
        outlined_plans.push(info);
    }
    for block in &f.blocks {
        if outlined_blocks.contains(&block.id.0) {
            continue;
        }
        em.cur_block = Some(block.id.0);
        em.canonical_float_locals.clear();
        let _ = writeln!(em.out, "bb{}:", block.id.0);
        if let Some(pg) = em.pgo_gen {
            pg.emit_block_entry(&mut em.out, f.id.0, block.id.0);
        }
        for (si, stmt) in block.stmts.iter().enumerate() {
            em.cur_stmt = si;
            em.cur_span = stmt.span();
            let start = em.out.len();
            if metered { em.emit_step_charge(); }
            em.emit_stmt(stmt)?;
            if let Some(info) = &mut debug { info.annotate(&mut em.out, start, stmt.span()); }
        }
        em.cur_span = block.terminator.span();
        let start = em.out.len();
        if metered { em.emit_step_charge(); }
        em.emit_term(&block.terminator)?;
        if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
            return Err(CodegenError::new("foreign element borrow must end at a call"));
        }
        if let Some(info) = &mut debug { info.annotate(&mut em.out, start, block.terminator.span()); }
    }
    for (plan, outlined) in loop_plans.iter().zip(outlined_plans.iter()) {
        em.emit_loop_guard_and_clone(plan, outlined.as_ref())?;
    }
    let inv_trampolines = std::mem::take(&mut em.inv_len_trampolines);
    for ((_src, ebb), (lbl, pairs)) in inv_trampolines {
        let _ = writeln!(em.out, "{lbl}:");
        for (idx_local, slice_local) in pairs {
            let idx_ty = llvm_type(em.m, &em.f.locals[idx_local.index()].ty);
            let idx_v = em.load_local(idx_local);
            let (sptr, sty) = em.emit_place_ptr(&Place::local(slice_local))?;
            let actual_ptr = match sty {
                Type::Ref { .. } => {
                    let p = em.next_tmp();
                    let _ = writeln!(em.out, "  {p} = load ptr, ptr {sptr}");
                    p
                }
                _ => sptr,
            };
            let len_p = em.next_tmp();
            let _ = writeln!(em.out, "  {len_p} = getelementptr %slime.Slice, ptr {actual_ptr}, i32 0, i32 1");
            let len_v = match em.opts.target {
                Target::Native => {
                    let l64 = em.next_tmp();
                    let _ = writeln!(em.out, "  {l64} = load i64, ptr {len_p}");
                    if idx_ty == "i32" {
                        let l32 = em.next_tmp();
                        let _ = writeln!(em.out, "  {l32} = trunc i64 {l64} to i32");
                        l32
                    } else {
                        l64
                    }
                }
                Target::Wasm32 => {
                    let l32 = em.next_tmp();
                    let _ = writeln!(em.out, "  {l32} = load i32, ptr {len_p}");
                    if idx_ty == "i64" {
                        let l64 = em.next_tmp();
                        let _ = writeln!(em.out, "  {l64} = zext i32 {l32} to i64");
                        l64
                    } else {
                        l32
                    }
                }
            };
            let cmp = em.next_tmp();
            let _ = writeln!(em.out, "  {cmp} = icmp ule {idx_ty} {idx_v}, {len_v}");
            let _ = writeln!(em.out, "  call void @llvm.assume(i1 {cmp})");
        }
        let _ = writeln!(em.out, "  br label %bb{ebb}");
    }
    let inv_enter_trampolines = std::mem::take(&mut em.inv_len_enter_trampolines);
    for ((_src, then_bb), (lbl, p_oks)) in inv_enter_trampolines {
        let _ = writeln!(em.out, "{lbl}:");
        for p_ok in p_oks {
            let _ = writeln!(em.out, "  call void @llvm.assume(i1 {p_ok})");
        }
        let _ = writeln!(em.out, "  br label %bb{then_bb}");
    }

    out.push_str(&em.scratch);
    out.push_str(&em.out);
    let literals = std::mem::take(&mut em.literals);
    drop(em);
    tbaa.clear_active_alias_scopes();
    let _ = writeln!(out, "}}");
    for (bytes, id) in literals {
        let n = bytes.len().max(1);
        let (ty, align) = if options.target == Target::Native { ("i8", 1) } else { ("i32", 4) };
        let suffix = if worker.is_some() { ".worker" } else { "" };
        let _ = write!(out, "@.slime.str.{}.{id}{suffix} = private unnamed_addr constant [{n} x {ty}] [", f.id.0);
        if bytes.is_empty() { let _ = write!(out, "{ty} 0"); }
        for (i, byte) in bytes.iter().enumerate() {
            if i > 0 { out.push_str(", "); }
            let _ = write!(out, "{ty} {byte}");
        }
        let _ = writeln!(out, "], align {align}");
    }
    let _ = writeln!(out);
    Ok(())
}

// Worker-specialized calls use the active scope. Parallel reductions must
// also know which callbacks may enter a worker from an ordinary caller.
