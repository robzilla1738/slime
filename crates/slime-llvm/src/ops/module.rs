use super::super::*;

pub(crate) fn emit_module_inner(
    module: &Module,
    options: &CodegenOptions,
    sources: Option<&slime_diagnostics::SourceMap>,
    batches: &[compute::Batch],
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<EmittedModule, CodegenError> {
    let record_files = record_files.filter(|_| options.target == Target::Native);
    let trap_sources = trap_sources.or(sources);
    let device = crate::freestanding::is_device(options);
    let emit_trap_reports = options.target == Target::Native && !device
        && options.trap_mode == TrapMode::TrapCode;
    let mut trap_msgs = TrapMsgs::default();
    let mut explicit_roots: Vec<_> = options
        .wasm_exports
        .iter()
        .filter_map(|name| module.func_by_name(name).map(|f| f.id))
        .collect();
    let native_maps = options.target == Target::Native && !batches.is_empty();
    if native_maps && options.export_aliases.is_empty() && explicit_roots.is_empty() {
        explicit_roots = release_roots(module, &[]);
    }
    for batch in batches {
        let f = module.func_by_name(&batch.function)
            .ok_or_else(|| CodegenError::new(format!("missing compute function {}", batch.function)))?;
        if !explicit_roots.contains(&f.id) {
            explicit_roots.push(f.id);
        }
    }
    for (mir_name, _) in &options.export_aliases {
        if let Some(f) = module.func_by_name(mir_name) {
            if !explicit_roots.contains(&f.id) {
                explicit_roots.push(f.id);
            }
        }
    }
    let adapter_syms: Vec<String> = options
        .app_adapter
        .as_ref()
        .map(AppAdapterSpec::exported_symbols)
        .unwrap_or_default();
    if let Some(ref adapter) = options.app_adapter {
        for mir_name in adapter.required_mir_fns() {
            if let Some(f) = module.func_by_name(mir_name) {
                if !explicit_roots.contains(&f.id) {
                    explicit_roots.push(f.id);
                }
            }
        }
    }

    let shake = |roots: &[slime_mir::FuncId]| {
        let mut shaken = tree_shake(module, roots).0;
        if native_maps {
            // The scalar tail needs its helper reachable, but an internal map
            // such as "div" must never replace a C library symbol.
            shaken.entry_points.retain(|id| {
                let f = &shaken.functions[id.index()];
                f.is_pub || !batches.iter().any(|batch| batch.function == f.name)
                    || options.export_aliases.iter().any(|(name, _)| name == &f.name)
            });
        }
        shaken
    };
    let mut m_owned: Option<Module> = if options.profile == BuildProfile::Release {
        let rel_roots = release_roots(module, &explicit_roots);
        if let Err(diags) = check_release_invariants(module, &rel_roots) {
            let msgs: Vec<String> = diags
                .into_iter()
                .map(|d| format!("[{}] {}", d.code, d.message))
                .collect();
            return Err(CodegenError::new(format!(
                "release invariant violated:\n{}",
                msgs.join("\n")
            )));
        }
        Some(shake(&rel_roots))
    } else if options.tree_shake {
        Some(shake(&explicit_roots))
    } else {
        None
    };
    // Private functions use bare names in LLVM IR. On MSVC a task module
    // also needs the CRT's atexit. Calls use FuncId, so only the emitter's
    // own copy needs a distinct spelling for a private helper.
    if options.target == Target::Native && options.native_triple.contains("windows-msvc") {
        let current = m_owned.as_ref().unwrap_or(module);
        if conc::module_uses_tasks(current) {
            let helper = current.func_by_name("atexit");
            if helper.is_some_and(|f| f.is_pub || current.entry_points.contains(&f.id))
                || current.extern_fns.iter().any(|f| f.symbol == "atexit")
                || options.export_aliases.iter().any(|(name, alias)| name == "atexit" || alias == "atexit")
            {
                return Err(CodegenError::new(
                    "external symbol `atexit` is reserved by the MSVC task runtime",
                ));
            }
            if let Some(id) = helper.map(|f| f.id) {
                let owned = m_owned.get_or_insert_with(|| module.clone());
                owned.functions[id.index()].name = format!("__slime.local.atexit.{}", id.0);
            }
        }
    }
    let pgo_profile_opt = match &options.pgo {
        profile::PgoMode::Use(p) if options.target == Target::Native => {
            profile::validate_profile_for_target(p, &options.native_triple)
                .map_err(CodegenError::new)?;
            Some(p)
        }
        _ => None,
    };
    if device {
        crate::freestanding::validate(m_owned.as_ref().unwrap_or(module))?;
    }
    let mut guard_hints: Vec<profile::specialize::GuardHint> = Vec::new();
    let run_proved = sources.is_none()
        && options.trap_mode != TrapMode::TrapSite
        && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3 | OptLevel::Oz);
    let m: &Module = if run_proved || pgo_profile_opt.is_some() {
        let owned = m_owned.get_or_insert_with(|| module.clone());
        if run_proved {
            let proved_cfg = slime_mir::passes::proved_opt::ProvedOptConfig {
                // Dev builds keep MIR shape/trap/nsw counts aligned with `-O0`
                // (preserving `b03_llvm_slices`); Release builds run the full
                // fixed-point inliner, proved bounds/overflow pass, and loop versioning.
                enable_inline: options.profile == BuildProfile::Release
                    && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3),
                enable_bounds_hoist: options.profile == BuildProfile::Release
                    && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3),
                enable_loop_versioning: options.profile == BuildProfile::Release
                    && options.opt_level == OptLevel::O3,
                enable_private_layout: options.app_adapter.is_none()
                    && batches.is_empty()
                    && options.wasm_exports.is_empty()
                    && options.export_aliases.is_empty(),
                ..slime_mir::passes::proved_opt::ProvedOptConfig::default()
            };
            let _ = slime_mir::passes::proved_opt::run_proved_passes(owned, &proved_cfg);
        }
        if let Some(prof) = pgo_profile_opt {
            let mut protected: std::collections::BTreeSet<slime_mir::FuncId> = options
                .wasm_exports
                .iter()
                .chain(batches.iter().map(|b| &b.function))
                .chain(options.export_aliases.iter().map(|(name, _)| name))
                .filter_map(|name| owned.func_by_name(name).map(|f| f.id))
                .collect();
            if let Some(ref adapter) = options.app_adapter {
                for mir_name in adapter.required_mir_fns() {
                    if let Some(f) = owned.func_by_name(mir_name) {
                        protected.insert(f.id);
                    }
                }
            }
            let (_, hints) =
                profile::specialize::specialize_hot_values(owned, prof, &protected);
            guard_hints = hints;
            if options.profile == BuildProfile::Release
                && matches!(options.opt_level, OptLevel::O2 | OptLevel::O3)
            {
                let pgo_opt_mode = slime_mir::opt::OptMode::ProfileGuided(prof.clone());
                let _ = slime_mir::opt::run_single_pass(
                    owned,
                    slime_mir::opt::PassId::Inline,
                    &pgo_opt_mode,
                );
                let _ = slime_mir::opt::run_single_pass(
                    owned,
                    slime_mir::opt::PassId::Specialize,
                    &pgo_opt_mode,
                );
                let _ = slime_mir::opt::run_single_pass(
                    owned,
                    slime_mir::opt::PassId::ColdOutline,
                    &pgo_opt_mode,
                );
            }
        }
        &*owned
    } else {
        m_owned.as_ref().unwrap_or(module)
    };

    let backend = match options.target {
        Target::Native => slime_mir::BackendKind::LlvmNative,
        Target::Wasm32 => slime_mir::BackendKind::LlvmWasm32,
    };
    if let Err(diags) = slime_mir::ops::check_module_backend_ops(m, backend) {
        let mut msgs: Vec<String> = Vec::new();
        for d in diags {
            let msg = format!("[{}] {}", d.code, d.message);
            if !msgs.contains(&msg) {
                msgs.push(msg);
            }
        }
        return Err(CodegenError::new(msgs.join("\n")));
    }
    let uses_tables = module_uses_tables(m);
    let uses_columns = module_uses_columns(m);
    let column_loops = uses_columns
        && options.opt_level == OptLevel::O3
        && is_aarch64_native(options)
        && !options.native_triple.starts_with("aarch64_be");
    let uses_wasm_sched =
        options.target == Target::Wasm32 && wasm_sched::module_uses_wasm_parked_waits(m);
    let mut observers = HeapObservers::default();
    for f in &m.functions {
        match f.intrinsic {
            Some(slime_mir::MirIntrinsic::HeapAllocs) => observers.events = true,
            Some(slime_mir::MirIntrinsic::HeapBytes) => observers.bytes = true,
            _ => {}
        }
    }
    let uses_slots = m.functions.iter().any(|f|
        matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::HandleSlot { .. })));
    let mut uses_alloc = uses_tables
        || uses_slots
        || uses_columns
        || module_uses_alloc(m)
        || (options.target == Target::Wasm32 && options.host_allocator)
        || uses_wasm_sched;
    let uses_slices = module_mentions_slice_types(m);

    let mut out = String::with_capacity(4096);
    let triple = match options.target {
        Target::Native => options.native_triple.as_str(),
        Target::Wasm32 => "wasm32-unknown-unknown",
    };
    let _ = writeln!(out, "; Generated by slime-llvm (LLVM 18 opaque pointers)");
    let source_name = if options.target == Target::Wasm32 && options.strip_wasm {
        "slime_module"
    } else {
        m.name.as_str()
    };
    let _ = writeln!(out, "source_filename = \"{}\"", source_name);
    if let Some(layout) = crate::target::canonical_datalayout(options.target, triple) {
        let _ = writeln!(out, "target datalayout = \"{layout}\"");
    }
    let _ = writeln!(out, "target triple = \"{}\"", triple);
    if options.target == Target::Native {
        options.target_cpu.validate_for_triple(triple)?;
    }
    let resolved_cpu = crate::target::resolve_target_cpu(
        options.target,
        options.target_cpu,
        triple,
        options.simd128,
    );
    let _ = writeln!(out);

    // Emit target-specific slice ABI type:
    // - Native: `{ ptr, i64 }` (16 B, align 8). C adapters widen 32-bit lengths.
    // - Wasm32:        `{ ptr, i32 }` (8 B, align 4  — matches slime-interop WASM32 & slime_host.mjs)
    if uses_slices {
        match options.target {
            Target::Native => {
                let _ = writeln!(out, "%slime.Slice = type {{ ptr, i64 }}");
                if !m.adapted_slice_elements.is_empty() {
                    let _ = writeln!(out, "{}", view::declaration(options));
                }
            }
            Target::Wasm32 => {
                let _ = writeln!(out, "%slime.Slice = type {{ ptr, i32 }}");
            }
        }
    }

    // Emit struct types.
    for s in &m.structs {
        let fields: Vec<String> = s.fields.iter().enumerate().map(|(i, f)| {
            shaped_storage_type(m, &f.ty, field_narrow_shape(m, s.id, i, options.target).as_ref())
        }).collect();
        if fields.is_empty() {
            let _ = writeln!(out, "%struct.S{} = type {{}}", s.id.0);
        } else {
            let _ = writeln!(out, "%struct.S{} = type {{ {} }}", s.id.0, fields.join(", "));
        }
    }

    // Emit enum types: compact `{ i32 }` for unit-only enums, 8-byte aligned payload for others.
    for e in &m.enums {
        let max_bytes = enum_max_payload_bytes(m, e.id.0, options.target);
        if max_bytes == 0 {
            let _ = writeln!(out, "%enum.E{} = type {{ i32 }}", e.id.0);
        } else {
            let words = max_bytes.div_ceil(8);
            let _ = writeln!(out, "%enum.E{} = type {{ i32, [{} x i64] }}", e.id.0, words);
        }
    }

    if uses_tables || module_mentions_table_types(m) {
        let _ = writeln!(out, "%slime.Handle = type {{ i32, i32, i32 }}");
        let _ = writeln!(out, "%slime.Buffer = type {{ ptr, i32, i32, i32, i32 }}");
        let _ = writeln!(out, "%slime.Slot = type {{ i32, i32, i32 }}");
        let _ = writeln!(
            out,
            "%slime.Table = type {{ ptr, i32, i32, i32, i32, i32, ptr, ptr, ptr, i32, i32, i32 }}"
        );
    }
    if uses_columns || module_mentions_columns_types(m) {
        let _ = writeln!(out, "%slime.Columns = type {{ ptr, i32, i32 }}");
    }
    let _ = writeln!(out);

    // T13b extern "c" declarations (zero bytes when module has no extern_fns).
    for ext in &m.extern_fns {
        if native_memory::emit(&mut out, m, ext, options.target)? {
            continue;
        }
        let ret_abi = abi::return_abi(m, &ext.ret, options);
        let ext_ret_lty = llvm_type(m, &ext.ret);
        let ext_ret = abi::return_header(&ret_abi, &ext_ret_lty);
        let mut ext_params = Vec::new();
        if let abi::ReturnAbi::Sret { lty, align } = &ret_abi {
            ext_params.push(format!("ptr sret({lty}) align {align}"));
        }
        let mut param_abi = abi::Parameters::new(m, options, &ext.ret);
        for t in &ext.params {
            if matches!(t, Type::Unit) {
                continue;
            }
            let mode = param_abi.next(m, t, options);
            ext_params.push(abi::argument_type(m, t, options, &mode));
        }
        let _ = writeln!(
            out,
            "declare {ext_ret} @{}({})",
            ext.symbol,
            ext_params.join(", ")
        );
    }

    // Trap declarations / globals.
    for t in ["i32", "i64"] {
        let _ = writeln!(out, "declare {t} @llvm.ctpop.{t}({t})");
        let _ = writeln!(out, "declare {t} @llvm.ctlz.{t}({t}, i1 immarg)");
        let _ = writeln!(out, "declare {t} @llvm.cttz.{t}({t}, i1 immarg)");
    }
    let _ = writeln!(out, "declare void @llvm.trap() noreturn nounwind");
    let _ = writeln!(out, "declare void @llvm.assume(i1) nounwind");
    match (options.target, options.trap_mode) {
        (Target::Wasm32, TrapMode::TrapCode) => {
            let _ = writeln!(out, "@__slime_trap_code = global i32 0, align 4");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap(i32 %code) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %code, ptr @__slime_trap_code, align 4");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
        }
        (Target::Native, TrapMode::TrapCode) => {
            let _ = writeln!(out, "declare void @__slime_trap(i32) cold noreturn nounwind");
        }
        (Target::Wasm32, TrapMode::TrapSite) => {
            let _ = writeln!(out, "@__slime_trap_code = global i32 0, align 4");
            let _ = writeln!(out, "@__slime_trap_site_id = global i32 -1, align 4");
            let _ = writeln!(out, "@__slime_trap_val0 = global i64 0, align 8");
            let _ = writeln!(out, "@__slime_trap_val1 = global i64 0, align 8");
            let _ = writeln!(out, "@__slime_frame_depth = global i32 0, align 4");
            let _ = writeln!(out, "@__slime_frame_funcs = global [512 x i32] zeroinitializer, align 4");
            let _ = writeln!(out, "@__slime_frame_sites = global [512 x i32] zeroinitializer, align 4");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap_site(i32 %code, i32 %site, i64 %v0, i64 %v1) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %code, ptr @__slime_trap_code, align 4");
            let _ = writeln!(out, "  %use_cur = icmp eq i32 %site, -1");
            let _ = writeln!(out, "  %old_site = load i32, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  %eff_site = select i1 %use_cur, i32 %old_site, i32 %site");
            let _ = writeln!(out, "  store i32 %eff_site, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  store i64 %v0, ptr @__slime_trap_val0, align 8");
            let _ = writeln!(out, "  store i64 %v1, ptr @__slime_trap_val1, align 8");
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_trap(i32 %code) cold noreturn nounwind #0 {{"
            );
            let _ = writeln!(out, "  call void @__slime_trap_site(i32 %code, i32 -1, i64 0, i64 0)");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_set_trap_site_id(i32 %site) nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %site, ptr @__slime_trap_site_id, align 4");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden i32 @__slime_frame_push(i32 %func_id) nounwind #0 {{"
            );
            let _ = writeln!(out, "  %d = load i32, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  %ok = icmp ult i32 %d, 512");
            let _ = writeln!(out, "  br i1 %ok, label %save, label %done");
            let _ = writeln!(out, "save:");
            let _ = writeln!(out, "  %fp = getelementptr [512 x i32], ptr @__slime_frame_funcs, i32 0, i32 %d");
            let _ = writeln!(out, "  store i32 %func_id, ptr %fp, align 4");
            let _ = writeln!(out, "  %sp = getelementptr [512 x i32], ptr @__slime_frame_sites, i32 0, i32 %d");
            let _ = writeln!(out, "  store i32 -1, ptr %sp, align 4");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  %nd = add i32 %d, 1");
            let _ = writeln!(out, "  store i32 %nd, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  ret i32 %d");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_frame_set_site(i32 %depth, i32 %site) nounwind #0 {{"
            );
            let _ = writeln!(out, "  %ok = icmp ult i32 %depth, 512");
            let _ = writeln!(out, "  br i1 %ok, label %save, label %done");
            let _ = writeln!(out, "save:");
            let _ = writeln!(out, "  %sp = getelementptr [512 x i32], ptr @__slime_frame_sites, i32 0, i32 %depth");
            let _ = writeln!(out, "  store i32 %site, ptr %sp, align 4");
            let _ = writeln!(out, "  br label %done");
            let _ = writeln!(out, "done:");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
            let _ = writeln!(
                out,
                "define hidden void @__slime_frame_restore(i32 %depth) nounwind #0 {{"
            );
            let _ = writeln!(out, "  store i32 %depth, ptr @__slime_frame_depth, align 4");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
        }
        (Target::Native, TrapMode::TrapSite) => {
            let _ = writeln!(out, "declare void @__slime_trap(i32) cold noreturn nounwind");
            let _ = writeln!(out, "declare void @__slime_trap_site(i32, i32, i64, i64) cold noreturn nounwind");
            let _ = writeln!(out, "declare void @__slime_set_trap_site_id(i32) nounwind");
            let _ = writeln!(out, "declare i32 @__slime_frame_push(i32) nounwind");
            let _ = writeln!(out, "declare void @__slime_frame_set_site(i32, i32) nounwind");
            let _ = writeln!(out, "declare void @__slime_frame_restore(i32) nounwind");
        }
        (_, TrapMode::Unreachable) => {
            let _ = writeln!(
                out,
                "define internal void @__slime_trap(i32 %code) cold noreturn nounwind alwaysinline #0 {{"
            );
            let _ = writeln!(out, "  call void @llvm.trap()");
            let _ = writeln!(out, "  unreachable");
            let _ = writeln!(out, "}}");
        }
    }
    let _ = writeln!(out);

    // Intrinsic declarations (collected lazily or standard llvm.*).
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.sadd.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.sadd.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.uadd.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.uadd.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.ssub.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.ssub.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.usub.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.usub.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.smul.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.smul.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare {{ i32, i1 }} @llvm.umul.with.overflow.i32(i32, i32)");
    let _ = writeln!(out, "declare {{ i64, i1 }} @llvm.umul.with.overflow.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.sadd.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.sadd.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.uadd.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.uadd.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.ssub.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.ssub.sat.i64(i64, i64)");
    let _ = writeln!(out, "declare i32 @llvm.usub.sat.i32(i32, i32)");
    let _ = writeln!(out, "declare i64 @llvm.usub.sat.i64(i64, i64)");
    if uses_tables && table_retain::arm64_table_optimizations(options) {
        out.push_str(&crate::runtime_embeds::gunzip_str(
            crate::runtime_embeds::blobs::RETIRE_SLOTS_IR_GZ,
        ));
        out.push_str(&crate::runtime_embeds::gunzip_str(
            crate::runtime_embeds::blobs::RETAIN_PATTERN_IR_GZ,
        ));
    }
    if is_aarch64_native(options) {
        let _ = writeln!(out, "declare i32 @llvm.fptosi.sat.i32.f32(float)");
        let _ = writeln!(out, "declare i64 @llvm.fptosi.sat.i64.f64(double)");
    } else if is_x86_64_native(options) {
        let _ = writeln!(out, "declare i32 @llvm.x86.sse.cvttss2si(<4 x float>)");
        let _ = writeln!(out, "declare i64 @llvm.x86.sse2.cvttsd2si64(<2 x double>)");
    }
    for op in ["sqrt", "fabs", "floor", "ceil"] {
        let _ = writeln!(out, "declare float @llvm.{op}.f32(float)");
        let _ = writeln!(out, "declare double @llvm.{op}.f64(double)");
    }
    let _ = writeln!(out, "declare float @llvm.trunc.f32(float)");
    let _ = writeln!(out, "declare double @llvm.trunc.f64(double)");
    let _ = writeln!(
        out,
        "declare void @llvm.memcpy.p0.p0.i64(ptr noalias writeonly, ptr noalias readonly, i64, i1 immarg)"
    );
    let _ = writeln!(
        out,
        "declare void @llvm.memmove.p0.p0.i64(ptr writeonly, ptr readonly, i64, i1 immarg)"
    );
    let _ = writeln!(
        out,
        "declare void @llvm.memset.p0.p0.i64(ptr writeonly, i8, i64, i1 immarg)"
    );
    if column_loops {
        let _ = writeln!(out, "declare <16 x i8> @llvm.aarch64.neon.addp.v16i8(<16 x i8>, <16 x i8>)");
    }
    cap_symbols::emit_declarations(&mut out, m, options.target, fault_inject);
    if let Some(files) = record_files {
        record_sites::declare(&mut out, m, files);
    }
    let _ = writeln!(out);

    // Emit allocator ONLY if actually used (pure compute kernels stay tiny with zero allocator!).
    if observers.events {
        out.push_str("@__slime_heap_events = internal global i64 0, align 8\n");
    }
    if m.functions.iter().any(|f| f.intrinsic == Some(slime_mir::MirIntrinsic::BufferCopies)) {
        let storage = if options.target == Target::Native { "thread_local " } else { "" };
        let _ = writeln!(out, "@__slime_buffer_copies = internal {storage}global i64 0, align 8");
    }
    if observers.bytes {
        let storage = if options.target == Target::Native { "thread_local " } else { "" };
        let _ = writeln!(out, "@__slime_heap_bytes = internal {storage}global i64 0, align 8");
    }
    if uses_slots {
        crate::runtime::handles::emit_registry(&mut out, options.target);
    }
    if uses_alloc {
        emit_allocator(&mut out, options.target, observers);
    } else if options.target == Target::Wasm32 && uses_slices {
        let _ = writeln!(out, "declare i32 @llvm.wasm.memory.size.i32(i32)");
    }
    // LLVM may lower any aggregate initialization or copy to a libc call,
    // including allocation-free kernels on targets without bulk memory.
    if options.target == Target::Wasm32 {
        emit_wasm32_libc_shims(&mut out);
    }

    // Emit globals.
    for g in &m.globals {
        let gty = llvm_type(m, &g.ty);
        let init = llvm_const(&g.init);
        let _ = writeln!(out, "@global_{} = global {} {}", g.id.0, gty, init);
    }
    if !m.globals.is_empty() {
        let _ = writeln!(out);
    }

    // Emit `@once const` storage cells and optional exit-time teardown.
    let mut once_cells: std::collections::BTreeMap<u32, (&Type, Option<slime_mir::FuncId>)> =
        std::collections::BTreeMap::new();
    for f in &m.functions {
        if let Some(slime_mir::MirIntrinsic::OnceGet { id, elem_ty, drop_fn, .. }) = &f.intrinsic {
            once_cells.entry(*id).or_insert((elem_ty, *drop_fn));
        }
    }
    let needs_dyn_once_tls = m
        .functions
        .iter()
        .any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::OnceLockBegin { .. })));
    if (!once_cells.is_empty() || needs_dyn_once_tls) && options.target == Target::Native {
        let _ = writeln!(out, "@__slime_once_tid = internal thread_local global i8 0, align 4");
        if !options.native_triple.contains("windows") {
            let _ = writeln!(out, "declare i32 @sched_yield()");
        }
    }
    if needs_dyn_once_tls && options.target == Target::Native {
        let _ = writeln!(out, "define weak void @__slime_task_push_cleanup(ptr %fn, ptr %ctx) nounwind #0 {{ ret void }}");
        let _ = writeln!(out, "define weak void @__slime_task_pop_cleanup() nounwind #0 {{ ret void }}");
        let _ = writeln!(out, "define internal void @__slime_once_abort_cb(ptr %blk) nounwind #0 {{");
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  store atomic i64 0, ptr %blk release, align 8");
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}");
    }
    if !once_cells.is_empty() {
        let mut once_drops: Vec<(u32, &Type, slime_mir::FuncId)> = Vec::new();
        for (&id, &(elem_ty, drop_fn)) in &once_cells {
            let lty = llvm_type(m, elem_ty);
            let (_, al) = llvm_type_size_align(m, elem_ty, options.target);
            let _ = writeln!(out, "@__slime_once_state_{id} = internal global i64 0, align 8");
            if lty != "{}" {
                let _ = writeln!(
                    out,
                    "@__slime_once_val_{id} = internal global {lty} zeroinitializer, align {}",
                    al.max(1)
                );
            }
            if options.target == Target::Native {
                if let Some(df) = drop_fn {
                    once_drops.push((id, elem_ty, df));
                }
            }
        }
        if !once_drops.is_empty() {
            if !conc::module_uses_tasks(m) {
                let _ = writeln!(
                    out,
                    "@llvm.global_dtors = appending global [1 x {{ i32, ptr, ptr }}] [ {{ i32, ptr, ptr }} {{ i32 65535, ptr @__slime_once_destroy, ptr null }} ]"
                );
            }
            let _ = writeln!(out, "define internal void @__slime_once_destroy() nounwind #0 {{");
            let _ = writeln!(out, "entry:");
            let _ = writeln!(out, "  br label %once_drop_0");
            for (idx, &(id, elem_ty, df)) in once_drops.iter().enumerate() {
                let next_lbl = if idx + 1 < once_drops.len() {
                    format!("once_drop_{}", idx + 1)
                } else {
                    "once_drop_done".to_owned()
                };
                let _ = writeln!(out, "once_drop_{idx}:");
                let _ = writeln!(
                    out,
                    "  %os_{idx} = atomicrmw xchg ptr @__slime_once_state_{id}, i64 0 acq_rel, align 8"
                );
                let _ = writeln!(out, "  %or_{idx} = icmp eq i64 %os_{idx}, 2");
                let _ = writeln!(out, "  br i1 %or_{idx}, label %once_run_{idx}, label %{next_lbl}");
                let _ = writeln!(out, "once_run_{idx}:");
                let df_fn = &m.functions[df.index()];
                let df_ref = matches!(df_fn.locals.first().map(|l| &l.ty), Some(Type::Ref { .. }));
                let c_lty = llvm_type(m, elem_ty);
                let (_, c_al) = llvm_type_size_align(m, elem_ty, options.target);
                if df_ref || abi::indirect(m, elem_ty, options).is_some() {
                    let _ = writeln!(out, "  call void @{}(ptr @__slime_once_val_{id})", df_fn.name);
                } else if let Some(cty) = abi::coerced_param(m, elem_ty, options) {
                    let cal = abi::coerced_align(cty, c_al);
                    let _ = writeln!(out, "  %odcs_{idx} = alloca {cty}, align {cal}");
                    let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %odcs_{idx}, align {cal}");
                    let _ = writeln!(out, "  %odv_{idx} = load {c_lty}, ptr @__slime_once_val_{id}, align {}", c_al.max(1));
                    let _ = writeln!(out, "  store {c_lty} %odv_{idx}, ptr %odcs_{idx}, align {}", c_al.max(1));
                    let _ = writeln!(out, "  %odc_{idx} = load {cty}, ptr %odcs_{idx}, align {cal}");
                    let _ = writeln!(out, "  call void @{}({cty} %odc_{idx})", df_fn.name);
                } else {
                    let _ = writeln!(out, "  %odv_{idx} = load {c_lty}, ptr @__slime_once_val_{id}, align {}", c_al.max(1));
                    let _ = writeln!(out, "  call void @{}({c_lty} %odv_{idx})", df_fn.name);
                }
                let _ = writeln!(out, "  br label %{next_lbl}");
            }
            let _ = writeln!(out, "once_drop_done:");
            let _ = writeln!(out, "  ret void");
            let _ = writeln!(out, "}}");
        }
        let _ = writeln!(out);
    }

    // Emit SoA table runtime helpers ONLY if used.
    let mut table_conv_types = Vec::new();
    let mut layouts = SoaLayouts::default();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                match s {
                    Statement::Assign {
                        rvalue: Rvalue::TableIntoColumns { table },
                        ..
                    } => {
                        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                            table_conv_types.push(etid.0);
                            layouts.packed_columns.insert(etid.0);
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    Statement::Assign {
                        rvalue: Rvalue::ColumnsIntoTable { columns, .. },
                        ..
                    } => {
                        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, columns) {
                            table_conv_types.push(etid.0);
                            layouts.packed_columns.insert(etid.0);
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    Statement::Assign { rvalue: Rvalue::ColumnsProject { columns, .. }, .. }
                    | Statement::ColumnsRetainMut { columns, .. } => {
                        if let Ok((Type::Columns(etid), _)) = slime_mir::place_type(m, f, columns) {
                            layouts.packed_columns.insert(etid.0);
                        }
                    }
                    Statement::Assign {
                        rvalue: Rvalue::TableGetMut { table, .. },
                        ..
                    }
                    | Statement::TableRetainMut { table, .. }
                    | Statement::TablePairMut { table, .. }
                    | Statement::TableForEachPairMut { table, .. } => {
                        if let Ok((Type::Table(etid), _)) = slime_mir::place_type(m, f, table) {
                            layouts.packed_tables.insert(etid.0);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    table_conv_types.sort();
    table_conv_types.dedup();

    // Initialize debug + TBAA metadata pools before emitting table helpers.
    let mut debug = sources.map(|sources| DebugInfo::new(sources, options)).transpose()?;
    let max_cols = m
        .table_types
        .iter()
        .enumerate()
        .map(|(i, tt)| table_storage_cols(m, i as u32, &tt.elem_ty, options.target, &layouts).len().max(layouts.columns(m, i as u32, options.target).len()))
        .max()
        .unwrap_or(0);
    let mut tbaa = crate::tbaa::Tbaa::new(
        max_cols, uses_tables || uses_columns, column_loops, debug.as_mut(),
    );

    let mut drop_tbl_ids = table_conv_types.clone();
    let mut drop_col_ids = table_conv_types.clone();
    if uses_tables || uses_columns {
        for f in &m.functions {
            for b in &f.blocks {
                for stmt in &b.stmts {
                    if uses_tables {
                        collect_used_table_elem_types(m, f, stmt, &mut drop_tbl_ids);
                    }
                    if uses_columns {
                        collect_used_columns_elem_types(m, f, stmt, &mut drop_col_ids);
                    }
                }
            }
        }
        // Even a returned container with no local Drop gets a destructor.
        // Every nested owning buffer it visits needs its own row helpers.
        let mut roots = drop_tbl_ids.clone();
        roots.extend_from_slice(&drop_col_ids);
        roots.sort_unstable();
        roots.dedup();
        let mut tables_seen = Vec::new();
        let mut columns_seen = Vec::new();
        for id in roots {
            let row = &m.table_types[id as usize].elem_ty;
            if m.type_needs_drop(row) {
                collect_table_elem_types_in_ty(m, row, &mut drop_tbl_ids, &mut tables_seen);
                collect_columns_elem_types_in_ty(m, row, &mut drop_col_ids, &mut columns_seen);
            }
        }
    }
    if uses_tables {
        emit_table_runtime_common(&mut out, options.trap_mode);
        drop_tbl_ids.sort_unstable();
        drop_tbl_ids.dedup();
        for etid in &drop_tbl_ids {
            emit_table_helpers_for_type(&mut out, m, *etid, options.target, &tbaa, &layouts, options.trap_mode)?;
        }
    }
    if m.contains_secrets && uses_alloc && (uses_tables || module_mentions_table_types(m)) {
        let _ = writeln!(
            out,
            r#"define internal void @__slime_secret_buf_wipe(ptr %t, ptr %data, i32 %cap, i64 %elem_sz) nounwind #0 {{
entry:
  %sp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 4
  %sec = load i32, ptr %sp
  %is_sec = icmp ne i32 %sec, 0
  %nz = icmp ne ptr %data, null
  %cnz = icmp ne i32 %cap, 0
  %a0 = and i1 %is_sec, %nz
  %ok = and i1 %a0, %cnz
  br i1 %ok, label %wipe, label %done
wipe:
  %c64 = zext i32 %cap to i64
  %bytes = mul i64 %c64, %elem_sz
  call void @llvm.memset.p0.p0.i64(ptr %data, i8 0, i64 %bytes, i1 true)
  br label %done
done:
  ret void
}}
define internal void @__slime_secret_free_buf(ptr %t, i64 %elem_sz) nounwind #0 {{
entry:
  %data = load ptr, ptr %t
  %cp = getelementptr %slime.Buffer, ptr %t, i32 0, i32 2
  %cap = load i32, ptr %cp
  call void @__slime_secret_buf_wipe(ptr %t, ptr %data, i32 %cap, i64 %elem_sz)
  call void @__slime_free(ptr %data)
  ret void
}}
"#
        );
    }

    if uses_columns {
        columns::emit_common(&mut out);
        drop_col_ids.sort_unstable();
        drop_col_ids.dedup();
        for etid in &drop_col_ids {
            let emit_conv = table_conv_types.binary_search(etid).is_ok();
            columns::emit_helpers_for_type(&mut out, m, *etid, options.target, &tbaa, emit_conv, options.trap_mode, &layouts.columns(m, *etid, options.target))?;
        }
    }

    emit_drop_helpers(&mut out, m, options.target, &drop_tbl_ids, &drop_col_ids, &layouts)?;

    // Collect `columns.retain_mut` callbacks so LLVM always inlines them into the
    // `noalias` bitmask compactor loop and auto-vectorizes the eval pass.
    let mut retain_callbacks = std::collections::HashSet::new();
    let mut addr_taken_fns = std::collections::HashSet::new();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if let Statement::ColumnsRetainMut { callback, .. }
                | Statement::ColumnsWithAt { callback, .. } = s
                {
                    retain_callbacks.insert(*callback);
                }
                collect_funcrefs_in_stmt(s, &mut addr_taken_fns);
            }
            match &b.terminator {
                Terminator::Call { callee, args, .. } => {
                    if !matches!(callee, Operand::FuncRef(_)) {
                        collect_funcrefs_in_operand(callee, &mut addr_taken_fns);
                    }
                    for a in args {
                        collect_funcrefs_in_operand(a, &mut addr_taken_fns);
                    }
                }
                Terminator::Branch { cond, .. } => {
                    collect_funcrefs_in_operand(cond, &mut addr_taken_fns);
                }
                Terminator::SwitchInt { discr, .. } => {
                    collect_funcrefs_in_operand(discr, &mut addr_taken_fns);
                }
                Terminator::Return { value, .. } => {
                    collect_funcrefs_in_operand(value, &mut addr_taken_fns);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }

    // Internal-only functions returning unit or <= 16 B enums use scalarized
    // register returns (`i32` / `{ i32, i64 }` / `{ i32, i64, i64 }`), preserving
    // `%enum.E*` memory layout strictly at public / `@export` / extern boundaries.
    let mut sroa_enum_rets = std::collections::HashMap::new();
    for func in &m.functions {
        let is_exported = func.is_pub
            || func.name == "main"
            || m.entry_points.contains(&func.id)
            || options.wasm_exports.contains(&func.name)
            || options.export_aliases.iter().any(|(mir_name, _)| mir_name == &func.name);
        if is_exported || addr_taken_fns.contains(&func.id) || retain_callbacks.contains(&func.id) {
            continue;
        }
        if let Type::Enum(eid) = func.ret_ty {
            if let Some(words) = sroa_enum_words(m, eid.0, options.target) {
                sroa_enum_rets.insert(func.id, (eid, words));
            }
        }
    }

    // Emit functions and populate sidecar trap metadata.
    let mut trap_table = TrapTable::new();
    let func_table_ids: Vec<u32> = m
        .functions
        .iter()
        .map(|func| {
            let (file, line, col, _) = resolve_site_loc(sources, func.span);
            trap_table.add_func(func.name.clone(), file, func.span.file, line, col)
        })
        .collect();
    let depth_plan = slime_mir::analyze_call_depth(m, &explicit_roots, slime_mir::DEFAULT_MAX_CALL_DEPTH);
    let func_frame_bytes: Vec<u64> = m
        .functions
        .iter()
        .map(|func| crate::limits::function_frame_bytes(m, func, options.target))
        .collect();
    let func_track_stack: Vec<bool> = m
        .functions
        .iter()
        .enumerate()
        .map(|(fi, func)| crate::limits::needs_stack_guard(&depth_plan, func_frame_bytes[fi], func))
        .collect();
    if m.has_function_budgets() {
        let tls = if options.target == Target::Native { "thread_local " } else { "" };
        let _ = writeln!(out, "@__slime_steps_remaining = internal {tls}global i64 -1, align 8");
    }
    crate::limits::emit_depth_globals(
        &mut out,
        options.target,
        options.trap_mode,
        depth_plan.any_checked(),
        func_track_stack.iter().any(|&v| v),
    );
    let mut exported = Vec::new();
    let mut specializations = std::collections::BTreeMap::new();
    let mut slice_checks = std::collections::BTreeSet::new();
    let mut pending_retain_fns = Vec::new();
    // Resolve extra external roots on the post-shake/post-opt module `m` so
    // `FuncId`s are never stale after `tree_shake` remapping.
    let mut extra_exports: Vec<slime_mir::FuncId> = options
        .wasm_exports
        .iter()
        .chain(batches.iter().map(|b| &b.function))
        .chain(options.export_aliases.iter().map(|(name, _)| name))
        .filter_map(|name| m.func_by_name(name).map(|f| f.id))
        .collect();
    if let Some(ref adapter) = options.app_adapter {
        for mir_name in adapter.required_mir_fns() {
            if let Some(f) = m.func_by_name(mir_name) {
                if !extra_exports.contains(&f.id) {
                    extra_exports.push(f.id);
                }
            }
        }
    }
    conc::emit_task_decls(&mut out, m, options);
    if uses_wasm_sched {
        wasm_sched::emit_scheduler_ir(&mut out, m, options.target);
    }
    let coro_plan = if uses_wasm_sched {
        Some(wasm_coro::CoroPlan::analyze(m, &addr_taken_fns))
    } else if options.target == Target::Native && conc::module_uses_tasks(m) {
        let p = wasm_coro::CoroPlan::analyze_native(m, options, &depth_plan, &func_track_stack);
        (!p.native_roots.is_empty()).then_some(p)
    } else {
        None
    };
    let native_coro = coro_plan.as_ref().filter(|_| options.target == Target::Native);
    if let Some(plan) = native_coro {
        let uses_select = m.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ChanSelectWait)));
        let already_now = uses_select || conc::module_uses_task_deadlines(m);
        if !uses_alloc {
            emit_allocator(&mut out, Target::Native, observers);
            uses_alloc = true;
        }
        native_coro::emit_native_coro_decls(&mut out, plan, already_now);
    }
    let workers = task_failure::Workers::emit(
        &mut out,
        m,
        options,
        &addr_taken_fns,
        &extra_exports,
        &depth_plan,
        &func_track_stack,
    );
    conc::emit_conc_helpers(&mut out, m, options, &workers, native_coro);
    if let Some(plan) = native_coro {
        native_coro::emit_native_coro_helpers(&mut out, m, plan);
    }
    let mut module_facts = crate::facts::proved::analyze_module(
        m,
        options.target,
        &extra_exports,
        options.trap_mode,
        &depth_plan,
        &func_track_stack,
    );
    relax_facts_for_abi(m, options, &sroa_enum_rets, &mut module_facts);
    let feat_attr = resolved_cpu.llvm_features_attr();
    let uwtable = if options.target == Target::Native && triple.contains("windows") {
        " uwtable(sync)"
    } else {
        ""
    };
    let base_group_body = if feat_attr.is_empty() {
        format!("\"target-cpu\"=\"{}\"{uwtable}", resolved_cpu.cpu)
    } else {
        format!(
            "\"target-cpu\"=\"{}\" \"target-features\"=\"{feat_attr}\"{uwtable}",
            resolved_cpu.cpu
        )
    };
    let (fn_attr_groups, attr_group_ir) = module_facts.assign_attr_groups(m, &base_group_body);

    let pgo_gen = (options.target == Target::Native
        && matches!(options.pgo, profile::PgoMode::Generate))
    .then(|| {
        profile::instrument::PgoGenPlan::new(m, triple, env!("CARGO_PKG_VERSION"))
    });
    if let Some(ref pg) = pgo_gen {
        pg.emit_ir_globals(&mut out);
    }
    let pgo_use = pgo_profile_opt.map(|prof| {
        profile::apply::PgoApply::new(m, prof.clone(), &guard_hints, &mut tbaa, debug.as_mut())
    });
    let extra_hits: std::collections::BTreeMap<String, u64> = guard_hints
        .iter()
        .map(|h| (h.spec_name.clone(), h.hot_hits))
        .collect();
    let emit_order: Vec<usize> = match pgo_profile_opt {
        Some(prof) => profile::pgo::sorted_fn_indices(m, prof, &extra_hits),
        None => (0..m.functions.len()).collect(),
    };

    for fi in emit_order {
        let func = &m.functions[fi];
        if func.is_pub || func.name == "main" || m.entry_points.contains(&func.id) {
            exported.push(func.name.clone());
        }
        let start = module.specializations.contains_key(&func.name).then(std::time::Instant::now);
        let offset = out.len();
        let force_inline = retain_callbacks.contains(&func.id);
        let specialized = workers.contains(func.id).then_some(&workers);
        let skip_normal = options.target == Target::Native
            && debug.is_none()
            && pgo_gen.is_none()
            && pgo_use.is_none()
            && specialized.is_some()
            && !workers.needs_normal(func.id)
            && func.extern_c.is_none()
            && func.intrinsic.is_none();
        let fn_facts = module_facts.for_fn(func.id);
        let attr_group = fn_attr_groups.get(&func.id).copied().unwrap_or(0);
        if let Some(plan) = coro_plan.as_ref().filter(|p| p.is_coro(func.id)) {
            if options.target == Target::Wasm32 {
                wasm_coro::emit_coro_and_wrapper(
                    &mut out,
                    m,
                    func,
                    options,
                    plan,
                    &mut tbaa,
                    fn_facts,
                    attr_group,
                    &mut slice_checks,
                    &mut pending_retain_fns,
                    &sroa_enum_rets,
                    &layouts,
                    &mut trap_table,
                    sources,
                    trap_sources,
                    emit_trap_reports.then_some(&mut trap_msgs),
                    fault_inject,
                    record_files,
                )?;
                if let Some(start) = start {
                    specializations.insert(func.name.clone(), EmissionCost {
                        elapsed: start.elapsed(),
                        ir_bytes: out.len() - offset,
                    });
                }
                continue;
            }
            native_coro::emit_native_coro(
                &mut out,
                m,
                func,
                options,
                plan,
                &workers,
                &mut tbaa,
                fn_facts,
                attr_group,
                &mut slice_checks,
                &mut pending_retain_fns,
                &sroa_enum_rets,
                &layouts,
                &mut trap_table,
                sources,
                trap_sources,
                emit_trap_reports.then_some(&mut trap_msgs),
                fault_inject,
                record_files,
            )?;
        }
        let normal_iter = (!skip_normal).then_some(None);
        for worker in normal_iter.into_iter().chain(specialized.map(Some)) {
            emit_function(
                &mut out,
                m,
                func,
                options,
                &mut tbaa,
                fn_facts,
                attr_group,
                &mut slice_checks,
                &mut pending_retain_fns,
                &sroa_enum_rets,
                &layouts,
                force_inline,
                if worker.is_none() { debug.as_mut() } else { None },
                func_table_ids[fi],
                &mut trap_table,
                sources,
                trap_sources,
                emit_trap_reports.then_some(&mut trap_msgs),
                worker,
                &workers,
                coro_plan.as_ref(),
                fault_inject,
                record_files,
                &depth_plan,
                func_frame_bytes[fi],
                func_track_stack[fi],
                pgo_gen.as_ref(),
                pgo_use.as_ref(),
            )?;
        }
        if let Some(start) = start {
            specializations.insert(func.name.clone(), EmissionCost {
                elapsed: start.elapsed(),
                ir_bytes: out.len() - offset,
            });
        }
    }
    if uses_wasm_sched {
        if let Some(ref plan) = coro_plan {
            plan.emit_helpers(&mut out, m, options);
        }
    }
    for helper in pending_retain_fns {
        out.push_str(&helper);
    }

    if let Some(print_ok) = options.result_main {
        if options.target == Target::Native {
            if let Some(main_fn) = m.func_by_name("main") {
                if let Some(eid) = crate::result_main::result_enum_id(m, &main_fn.ret_ty) {
                    crate::result_main::emit_result_main_wrapper(m, "main", eid, print_ok, &mut out)?;
                }
            }
        }
    }

    // Emit external symbol aliases for `@export("custom_sym")`, skipping any symbol owned by `app_adapter`.
    for (mir_name, export_sym) in &options.export_aliases {
        if adapter_syms.iter().any(|s| s == export_sym) {
            continue;
        }
        if export_sym == mir_name {
            if !exported.contains(export_sym) {
                exported.push(export_sym.clone());
            }
            continue;
        }
        let Some(func) = m.func_by_name(mir_name) else {
            return Err(CodegenError::new(format!(
                "export_aliases references missing MIR function `{}`",
                mir_name
            )));
        };
        let ret_abi = abi::return_abi(m, &func.ret_ty, options);
        let ret_lty = llvm_type(m, &func.ret_ty);
        let ret_hdr = abi::return_header(&ret_abi, &ret_lty);
        let sig_params = abi::signature(m, func, options);
        let call_args = sig_params.clone();
        let _ = writeln!(
            out,
            "define {} @{}({}) nounwind alwaysinline #0 {{",
            ret_hdr,
            export_sym,
            sig_params.join(", ")
        );
        if ret_hdr == "void" {
            let _ = writeln!(out, "  call void @{}({})", mir_name, call_args.join(", "));
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(
                out,
                "  %r = tail call {} @{}({})",
                ret_hdr,
                mir_name,
                call_args.join(", ")
            );
            let _ = writeln!(out, "  ret {} %r", ret_hdr);
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
        if !exported.contains(export_sym) {
            exported.push(export_sym.clone());
        }
    }

    let mut compute_decls = std::collections::BTreeSet::new();
    for batch in batches {
        let func = m.func_by_name(&batch.function)
            .ok_or_else(|| CodegenError::new(format!("compute function {} unavailable in this profile", batch.function)))?;
        if native_maps && !batch.simd {
            return Err(CodegenError::new("native compute requires a SIMD batch"));
        }
        let scalar_loop = native_maps.then(|| tbaa.scalar_loop(debug.as_mut()));
        compute::append_batch(&mut out, m, options, func, &batch.symbol, &batch.buffers, scalar_loop)
            .map_err(CodegenError::new)?;
        if options.target == Target::Wasm32 {
            exported.push(batch.symbol.clone());
        }
        if batch.simd {
            if !options.simd128 {
                return Err(CodegenError::new("forced SIMD batch requires simd128"));
            }
            let vector = format!("{}_simd", batch.symbol);
            let plan = compute::vector_plan_full(func, &batch.buffers, options.target)
                .map_err(|report| CodegenError::new(format!("unsupported SIMD batch after lowering: {report}")))?;
            if native_maps {
                compute::append_scalar_bytes(&mut out, &batch.symbol, plan.elem_bytes());
                exported.push(format!("{}_scalar", batch.symbol));
            }
            let mut batch_decls = std::collections::BTreeSet::new();
            let base_lanes = 128 / plan.elem_bits();
            if native_maps {
                // Keep `{symbol}_simd` directly at 128-bit for existing C ABI and
                // disassembly checks, and emit wider feature-selected variants
                // (`_simd_w256`, `_simd_w512`) whenever the resolved CPU supports them.
                let cold_true = tbaa.cold_trap_true();
                compute::append_simd_width_named(&mut out, &batch.symbol, "_simd", 128, &plan, &cold_true, &mut batch_decls);
                exported.push(vector);
                let mut wide_best = None;
                for w in resolved_cpu.legal_vector_widths_bits(triple) {
                    if w > 128 {
                        compute::append_simd_width(&mut out, &batch.symbol, w, &plan, &cold_true, &mut batch_decls);
                        let wide_sym = format!("{}_simd_w{w}", batch.symbol);
                        exported.push(wide_sym);
                        wide_best = Some((format!("_simd_w{w}"), w / plan.elem_bits()));
                    }
                }
                let (auto_suffix, auto_lanes) = wide_best.unwrap_or_else(|| ("_simd".to_owned(), base_lanes));
                compute::append_auto_target(&mut out, &batch.symbol, &auto_suffix, auto_lanes);
                exported.push(format!("{}_auto", batch.symbol));
                compute_decls.extend(batch_decls);
            } else {
                compute::append_simd(&mut out, &batch.symbol, &plan, options.target);
                exported.push(vector);
            }
        }
    }
    for decl in compute_decls {
        if !out.contains(&decl) {
            let _ = writeln!(out, "{decl}");
        }
    }

    if let Some(ref adapter) = options.app_adapter {
        let syms = emit_app_adapter(&mut out, m, adapter, options)?;
        for sym in syms {
            if !exported.contains(&sym) {
                exported.push(sym);
            }
        }
    }

    emit_slice_check_helpers(&mut out, &slice_checks, options.target, &tbaa, options.trap_mode);
    let print_usage = print::PrintUsage::scan(m);
    print::emit_helpers(&mut out, print_usage, options.target);

    // Only declare helpers referenced by this translation unit. Transcendentals
    // use the shared correctly-rounded freestanding C runtime across native and wasm32.
    for name in ["exp", "log", "log2", "tan", "atan2", "sin", "cos", "asin", "acos", "pow", "fmod", "round"] {
        for (suffix, ty) in [("f", "float"), ("", "double")] {
            let symbol = math_symbol(options.target, name, suffix == "f");
            if out.contains(&format!(" {ty} @{symbol}(")) {
                let second = if matches!(name, "atan2" | "pow" | "fmod") { format!(", {ty}") } else { String::new() };
                let _ = writeln!(out, "declare {ty} @{symbol}({ty}{second})");
            }
        }
    }

    let mut attr_group_ir = attr_group_ir;
    if !m.lanes_metadata.is_empty() {
        let mut next_mv_attr = attr_group_ir
            .lines()
            .filter(|l| l.starts_with("attributes #"))
            .count()
            .max(1);
        let tiers = crate::simd::multiversion::default_tiers_for_triple(triple, options.simd128);
        let mut mv_decls = std::collections::BTreeSet::new();
        let mut mv_init_fns = Vec::new();
        let scalar_loop_md = tbaa.scalar_loop(debug.as_mut());
        let cold_true_md = Some(tbaa.cold_true);
        for (&fid, meta) in &m.lanes_metadata {
            let func = m.functions.get(fid.index()).ok_or_else(|| {
                CodegenError::new(format!(
                    "`@lanes` metadata references missing function id {}",
                    fid.0
                ))
            })?;
            let lanes_opts = crate::simd::lanes_ifconv::LanesOptions {
                strict_nan: !func.is_fast_math,
                explicit_lanes: meta.lanes,
                scalar_loop_md,
                cold_true_md,
            };
            let bundle = crate::simd::multiversion::emit_multiversion_lanes_with_ctor(
                func,
                &func.name,
                triple,
                &tiers,
                lanes_opts,
                next_mv_attr,
                false,
            )
            .map_err(|e| CodegenError::new(format!("@lanes multiversion `{}`: {e}", func.name)))?;
            next_mv_attr += 1 + tiers.len();
            out.push_str(&bundle.ir);
            out.push('\n');
            mv_decls.extend(bundle.decls);
            for grp in bundle.attr_groups {
                let _ = writeln!(attr_group_ir, "{grp}");
            }
            if let Some(init_fn) = bundle.init_fn {
                mv_init_fns.push(init_fn);
            }
            for suffix in ["_dispatch", "_resolve", "_select_with_mask", "_selected_tier"] {
                let sym = format!("{}{suffix}", func.name);
                if !exported.contains(&sym) {
                    exported.push(sym);
                }
            }
        }
        for decl in mv_decls {
            if !out.contains(&decl) {
                let _ = writeln!(out, "{decl}");
            }
        }
        if !mv_init_fns.is_empty() && !out.contains("@llvm.global_ctors =") {
            let refs: Vec<&str> = mv_init_fns.iter().map(String::as_str).collect();
            out.push_str(&crate::simd::multiversion::emit_combined_global_ctors(&refs));
        }
    }

    finish_emitted_module(
        out,
        debug,
        tbaa,
        trap_msgs,
        attr_group_ir,
        options,
        triple,
        resolved_cpu,
        specializations,
        exported,
        uses_alloc,
        uses_tables,
        trap_table,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_emitted_module(
    mut out: String,
    debug: Option<DebugInfo<'_>>,
    tbaa: crate::tbaa::Tbaa,
    trap_msgs: TrapMsgs,
    attr_group_ir: String,
    options: &CodegenOptions,
    triple: &str,
    resolved_cpu: crate::ResolvedCpu,
    specializations: std::collections::BTreeMap<String, EmissionCost>,
    exported: Vec<String>,
    uses_alloc: bool,
    uses_tables: bool,
    trap_table: TrapTable,
) -> Result<EmittedModule, CodegenError> {
    if let Some(debug) = debug {
        debug.finish(&mut out);
    } else {
        tbaa.finish(&mut out);
    }
    trap_msgs.emit_ir(&mut out);
    if options.target == Target::Native && triple.contains("windows-msvc") && out.contains("@write(") {
        let decl = "declare i64 @write(i32, ptr, i64)";
        let wrapper = "declare i32 @_write(i32, ptr, i32)\n\
define internal i64 @__slime_write(i32 %fd, ptr %buf, i64 %len) nounwind #0 {\n\
  %len32 = trunc i64 %len to i32\n\
  %n = call i32 @_write(i32 %fd, ptr %buf, i32 %len32)\n\
  %ext = sext i32 %n to i64\n\
  ret i64 %ext\n\
}";
        if out.contains(decl) {
            out = out.replacen(decl, wrapper, 1);
        }
        out = out.replace("@write(", "@__slime_write(");
    }
    out.push_str(&attr_group_ir);
    Ok(EmittedModule {
        resolved_cpu,
        specializations,
        llvm_ir: out,
        target: options.target,
        exported_functions: exported,
        uses_allocator: uses_alloc,
        uses_tables,
        trap_table,
    })
}

/// Relax proved effect attributes for ABI-lowered hidden `sret` writes and
/// indirect/byval pointer parameter reads (for example Win64 `sret` and `ptr`).
fn relax_facts_for_abi(
    m: &Module,
    opts: &CodegenOptions,
    sroa_enum_rets: &std::collections::HashMap<slime_mir::FuncId, (slime_mir::EnumId, u32)>,
    facts: &mut crate::facts::proved::ModuleFacts,
) {
    use crate::facts::proved::MemoryEffect;
    for func in &m.functions {
        let Some(ff) = facts.fns.get_mut(&func.id) else {
            continue;
        };
        let has_sret = !sroa_enum_rets.contains_key(&func.id)
            && matches!(abi::return_abi(m, &func.ret_ty, opts), abi::ReturnAbi::Sret { .. });
        let mut params = abi::Parameters::new(m, opts, &func.ret_ty);
        let has_indirect_param = func.param_locals().iter().any(|l| {
            matches!(
                params.next(m, &l.ty, opts),
                abi::ParamAbi::Indirect(_) | abi::ParamAbi::StackSlice
            )
        });
        if has_sret {
            ff.memory = match ff.memory {
                MemoryEffect::None | MemoryEffect::ArgMemRead | MemoryEffect::ArgMemReadWrite => {
                    MemoryEffect::ArgMemReadWrite
                }
                MemoryEffect::Read | MemoryEffect::Unknown => MemoryEffect::Unknown,
            };
            ff.speculatable = false;
        } else if has_indirect_param && ff.memory == MemoryEffect::None {
            ff.memory = MemoryEffect::ArgMemRead;
            ff.speculatable = false;
        }
    }
}
