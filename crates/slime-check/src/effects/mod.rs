use super::*;

pub(crate) mod inference;
pub(crate) mod providers;
pub(crate) mod suspension;

pub(crate) fn builtin_cap_spec(name: &str) -> Option<&'static slime_diagnostics::builtins::CapSpec> {
    slime_diagnostics::builtins::cap_spec(name)
}

pub(crate) fn is_cap_runtime_active(name: &str) -> bool {
    builtin_cap_spec(name).is_some_and(|spec| spec.runtime_active)
}

pub(crate) fn extract_provider_cap(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_provider_cap(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

/// A file may select its own features. Without a concrete target both arms
/// must contribute effects, including effects reached through a destructor.
pub(super) fn reachable_when_arms(
    hir: &HirModule,
    span: Span,
    cond: &slime_syntax::targets::TargetCond,
) -> (bool, bool) {
    let selected = hir.target_context_for_file(span.file).map(|ctx| cond.eval(ctx));
    (selected != Some(false), selected != Some(true))
}

impl Checker<'_> {
    fn inactive_on_target(&self, span: Span) -> bool {
        self.hir
            .target_context_for_file(span.file)
            .is_some_and(|ctx| !self.active_when_cond.eval(ctx))
    }

    pub(crate) fn record_call_edge(&mut self, callee: DefId, span: Span) {
        if self.inactive_on_target(span) {
            return;
        }
        if let Some(caller) = self.current_fn_id {
            self.fn_direct_callees.entry(caller).or_default().push(callee);
        } else if self.in_test {
            self.current_test_callees.push(callee);
        }
    }

    pub(crate) fn record_unavailable_cap_call(&mut self, cap: &str, span: Span) {
        if is_cap_runtime_active(cap) || self.inactive_on_target(span) {
            return;
        }
        if let Some(fid) = self.current_fn_id {
            self.fn_direct_unavailable_caps
                .entry(fid)
                .or_default()
                .push((cap.to_owned(), span));
        }
    }

    pub(crate) fn emit_unavailable_cap_provider(&mut self, cap: &str, span: Span, detail: Option<String>) {
        let msg = detail.unwrap_or_else(|| {
            format!("no runtime provider for capability `{cap}` is available on this target yet")
        });
        let help = if builtin_cap_spec(cap).is_some() {
            format!(
                "library functions may declare `uses {{ {cap} }}`; host and deterministic providers for `{cap}` land in v0.5 T11"
            )
        } else {
            format!(
                "library functions may declare `uses {{ {cap} }}`; runtime binding of user-defined capabilities lands in v0.5 T11"
            )
        };
        self.diagnostics.push(
            Diagnostic::error(msg)
                .with_code("E0315")
                .with_primary(span, format!("unavailable capability `{cap}`"))
                .with_help(help),
        );
    }

    pub(crate) fn check_entry_point_caps(&mut self, caps: &[String], span: Span) {
        let eff_params = self
            .current_fn_id
            .and_then(|id| self.hir.fns.get(&id))
            .map(providers::effect_param_names)
            .unwrap_or_default();
        for cap in caps {
            if eff_params.contains(cap) {
                continue;
            }
            if !is_cap_runtime_active(cap) {
                self.emit_unavailable_cap_provider(cap, span, None);
            }
        }
    }

    pub(crate) fn check_fixed_clock(&mut self, args: &[HirCallArg], span: Span) {
        let [dt] = args else {
            self.diagnostics.push(
                Diagnostic::error(format!("`Clock.Fixed` expects one delta, found {}", args.len()))
                    .with_code("E0309")
                    .with_primary(span, "expected one argument: `dt: f32`"),
            );
            for arg in args {
                self.check_expr(&arg.value, None);
            }
            return;
        };
        if dt.mode != ArgMode::Normal || dt.label.as_deref().is_some_and(|label| label != "dt") {
            self.diagnostics.push(
                Diagnostic::error("invalid argument to `Clock.Fixed`")
                    .with_code("E0309")
                    .with_primary(dt.span, "pass the delta positionally or as `dt: value`"),
            );
        }
        let expected = Ty::Float(FloatTy::F32);
        // Legacy replay fixtures spell a frozen clock as Clock.Fixed(0).
        if matches!(dt.value.kind, HirExprKind::Literal(Literal::Int { suffix: None, .. }))
            && eval_const_i64(&dt.value) == Some(0)
        {
            self.expr_types.insert(dt.value.id, expected);
            return;
        }
        let got = self.check_expr(&dt.value, Some(&expected));
        if !self.tctx.unify(&got, &expected) {
            self.type_mismatch(dt.value.span, &expected, &got);
        }
    }

    pub(crate) fn check_capability_call(
        &mut self,
        cap_name: &str,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        if let Some(cdef) = self.hir.capabilities.get(cap_name) {
            if let Some(&oid) = cdef.ops.get(method) {
                self.require_capabilities(&[cap_name.to_owned()], call_span);
                let provided_by_with = self.active_caps.contains(cap_name)
                    && self.span_is_provided_by_with(cap_name, call_span);
                if !provided_by_with {
                    self.record_unavailable_cap_call(cap_name, call_span);
                }
                let Some(sig) = self.fn_sigs.get(&oid).cloned() else {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Error;
                };
                if args.len() != sig.params.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`{cap_name}.{method}` expects {} argument(s), found {}",
                            sig.params.len(),
                            args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect argument count"),
                    );
                }
                for (i, a) in args.iter().enumerate() {
                    let expected = sig.params.get(i).map(|(_, _, ty, _, _)| ty);
                    let got = self.check_expr(&a.value, expected);
                    if let Some(exp) = expected {
                        if !self.tctx.unify_coerce(&got, exp) {
                            self.type_mismatch(a.span, exp, &got);
                        }
                    }
                }
                return sig.ret.clone();
            }
            let mut ops: Vec<&str> = cdef.ops.keys().map(String::as_str).collect();
            ops.sort_unstable();
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(cap_name, method, &ops, &[], call_span, false);
            return Ty::Error;
        }

        let Some(spec) = builtin_cap_spec(cap_name) else {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(cap_name, method, &[], &[], call_span, false);
            return Ty::Error;
        };

        if cap_name == "Gpu" && matches!(method, "workgroup_barrier" | "storage_barrier") {
            if self.current_gpu_stage != Some(slime_hir::GpuStage::Compute) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`Gpu.{method}()` is only legal inside `@gpu(compute)` functions"
                    ))
                    .with_code("E0331")
                    .with_primary(call_span, "barrier outside compute shader"),
                );
            }
            if !args.is_empty() {
                self.diagnostics.push(
                    Diagnostic::error(format!("`Gpu.{method}()` takes no arguments"))
                        .with_code("E0309")
                        .with_primary(call_span, "expected 0 arguments"),
                );
            }
            return Ty::Unit;
        }

        if (cap_name, method) == ("Clock", "Fixed") {
            self.check_fixed_clock(args, call_span);
            return Ty::Capability(cap_name.to_owned());
        }
        if spec.provider_ctors.contains(&method) {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::Capability(cap_name.to_owned());
        }

        if !spec.methods.contains(&method) {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(
                cap_name,
                method,
                spec.methods,
                spec.provider_ctors,
                call_span,
                false,
            );
            return Ty::Error;
        }

        self.require_capabilities(&[cap_name.to_owned()], call_span);
        self.record_unavailable_cap_call(cap_name, call_span);
        if (cap_name, method) == ("Net", "wait") {
            return self.check_net_wait_call(args, call_span);
        }
        if let Some(ret) = self.check_table_cap_call(cap_name, method, args, call_span) {
            return ret;
        }
        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        match (cap_name, method) {
            ("Input", "pressed" | "held" | "released") => Ty::Bool,
            ("Gpu", "draw_instanced" | "dispatch" | "readback" | "map_read") => Ty::Unit,
            ("Window", "open" | "close") => Ty::Unit,
            ("Window", "width" | "height") => Ty::Int(IntTy::U32),
            ("Window", "is_open") => Ty::Bool,
            ("Audio", "sample_rate") => Ty::Int(IntTy::U32),
            ("Audio", "next_sample") => Ty::Float(FloatTy::F32),
            ("Audio", "push_sample") => Ty::Unit,
            ("Audio", "buffered") => Ty::Int(IntTy::U64),
            _ => Ty::Error,
        }
    }

    pub(crate) fn check_net_wait_call(&mut self, args: &[HirCallArg], call_span: Span) -> Ty {
        let elem = Box::new(self.tctx.fresh(InferKind::General));
        if args.len() != 4 {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`Net.wait` expects 4 argument(s), found {}",
                    args.len()
                ))
                .with_code("E0309")
                .with_primary(call_span, "incorrect argument count"),
            );
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::WaitEvent(elem);
        }
        let expected = [
            Ty::BuiltinHandle(crate::ty::HandleKind::TcpListener),
            Ty::VecList(Box::new(Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream))),
            Ty::Chan(elem.clone()),
            Ty::Int(IntTy::U64),
        ];
        for (a, want) in args.iter().zip(expected.iter()) {
            let got = self.check_expr(&a.value, Some(want));
            if !self.tctx.unify_coerce(&got, want) {
                self.type_mismatch(a.span, want, &got);
            }
        }
        Ty::WaitEvent(elem)
    }

    pub(crate) fn check_builtin_handle_method(
        &mut self,
        base: &HirExpr,
        hk: crate::ty::HandleKind,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        self.module_has_linear = true;
        self.require_capabilities(&[hk.cap().to_owned()], call_span);
        let Some(ret) = self.check_table_handle_method(hk, method, args, call_span) else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "unknown method `{method}` (or wrong argument count {}) on handle `{}`",
                    args.len(),
                    hk.name()
                ))
                .with_code("E0310")
                .with_primary(call_span, "unsupported handle operation"),
            );
            return Ty::Error;
        };
        if hk.is_consuming_method(method) {
            self.mark_moved_if_non_copy(base, &Ty::BuiltinHandle(hk));
        }
        ret
    }

    pub(crate) fn emit_unknown_cap_op(
        &mut self,
        cap_name: &str,
        member: &str,
        methods: &[&str],
        providers: &[&str],
        span: Span,
        is_field: bool,
    ) {
        let mut msg = if is_field {
            format!("unknown provider `{member}` on capability `{cap_name}`")
        } else if methods.is_empty() && builtin_cap_spec(cap_name).is_some() {
            format!(
                "unknown operation `{member}` on capability `{cap_name}` (no built-in operations are defined for this capability)"
            )
        } else {
            format!("unknown operation `{member}` on capability `{cap_name}`")
        };
        if !methods.is_empty() {
            msg.push_str(&format!("; valid operations: {}", methods.join(", ")));
        } else if !providers.is_empty() {
            msg.push_str(&format!("; valid providers: {}", providers.join(", ")));
        }

        let primary_label = if is_field {
            "unknown capability provider"
        } else {
            "unknown capability operation"
        };
        let candidates = if is_field {
            if providers.is_empty() { methods } else { providers }
        } else if methods.is_empty() {
            providers
        } else {
            methods
        };
        let help = if !is_field && cap_name == "Env" && matches!(member, "get" | "var") {
            "to read environment variables, use `Process.env(\"NAME\")` (with `uses { Process }`)"
                .to_owned()
        } else if !is_field && methods.is_empty() && !providers.is_empty() {
            format!(
                "`{cap_name}.{}` is a provider. Binding it does not add methods.",
                providers[0]
            )
        } else if let Some((best, dist)) = nearest_match(member, candidates) {
            let max_len = member.chars().count().max(best.chars().count());
            let prefix = if dist <= 3 || dist * 2 <= max_len {
                format!("did you mean `{cap_name}.{best}`?")
            } else {
                format!("nearest valid member: `{cap_name}.{best}`")
            };
            if !methods.is_empty() && !providers.is_empty() {
                // The closest spelling can be a poor match. Make each
                // alternative usable without guessing its qualifier.
                let qualify = |names: &[&str]| names.iter()
                    .map(|name| format!("{cap_name}.{name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{prefix} (operations: {}; providers: {})",
                    qualify(methods),
                    qualify(providers)
                )
            } else {
                prefix
            }
        } else {
            format!("declare `capability {cap_name} {{ fn {member}(...) }}` for custom operations")
        };
        self.diagnostics.push(
            Diagnostic::error(msg)
                .with_code("E0310")
                .with_primary(span, primary_label)
                .with_help(help),
        );
    }

    pub(crate) fn callee_caps(&self, def_id: DefId, declared: &[String]) -> Vec<String> {
        let mut caps: Vec<String> = declared.to_vec();
        if self.hir.fns.get(&def_id).is_some_and(|f| !f.vis.is_pub()) {
            if let Some(inf) = self.inferred_caps.get(&def_id) {
                for c in inf {
                    if !caps.iter().any(|d| d == c) {
                        caps.push(c.clone());
                    }
                }
            }
        }
        caps
    }

    pub(crate) fn require_callee_caps(&mut self, def_id: DefId, declared: &[String], span: Span) {
        self.require_call_caps(&self.callee_caps(def_id, declared), span, Some(def_id));
    }

    pub(crate) fn require_capabilities(&mut self, required: &[String], span: Span) {
        self.require_call_caps(required, span, None);
    }

    pub(crate) fn require_call_caps(&mut self, required: &[String], span: Span, callee: Option<DefId>) {
        if self.inactive_on_target(span) {
            return;
        }
        for cap in required {
            if self.in_entry_point && cap == "Console" {
                continue;
            }
            if !self.active_caps.contains(cap) {
                if !self.in_step {
                    if let Some(fid) = self.current_fn_id {
                        if let Some(f) = self.hir.fns.get(&fid) {
                            if f.vis.is_pub() || f.attrs.export.is_some() {
                                let mut diag = t11::missing_pub_cap_diagnostic(f, cap, span);
                                if let Some(path) = callee.and_then(|id| {
                                    t11::requirement_path(self.hir, id, cap)
                                }) {
                                    diag = diag.with_help(format!(
                                        "capability path for `{cap}` from the public boundary is {} -> {path}",
                                        f.name
                                    ));
                                }
                                self.diagnostics.push(diag);
                                continue;
                            }
                        }
                    }
                }
                let msg = if self.in_step {
                    format!("`@step` function cannot call operation requiring capability `{cap}`")
                } else {
                    format!("missing capability `{cap}` required by this call")
                };
                self.diagnostics.push(
                    Diagnostic::error(msg)
                        .with_code("E0315")
                        .with_primary(span, format!("requires capability `{cap}`"))
                        .with_help(format!(
                            "add `uses {{ {cap} }}` to the enclosing function or wrap the call in `with {{ ... }} {{ ... }}`"
                        )),
                );
            } else if self.in_entry_point && !is_cap_runtime_active(cap) {
                let provided_by_with = self.hir.capabilities.values().any(|decl| {
                    super::t10::package_leaf_name(&decl.name) == cap && decl.span.file == span.file
                }) && self.span_is_provided_by_with(cap, span);
                if !provided_by_with {
                    self.emit_unavailable_cap_provider(cap, span, None);
                }
            }
        }
    }

    fn span_is_provided_by_with(&self, cap: &str, target: Span) -> bool {
        if let Some(fid) = self.current_fn_id {
            if let Some(body) = self.hir.fns.get(&fid).and_then(|f| f.body.as_ref()) {
                return providers::block_provides_cap_at(body, cap, target);
            }
        }
        if self.in_test {
            return self
                .hir
                .tests
                .iter()
                .any(|t| providers::block_provides_cap_at(&t.body, cap, target));
        }
        false
    }

    pub(crate) fn check_entry_point_cap_reachability(&mut self) {
        providers::check_module_providers(self);
        suspension::check_module_effects(self);
        if self.fn_direct_unavailable_caps.is_empty() {
            return;
        }
        let mut main_roots: Vec<(String, DefId, Vec<DefId>)> = self
            .hir
            .fns
            .iter()
            .filter(|(_, f)| f.name == "main")
            .map(|(&id, f)| {
                let callees = self.fn_direct_callees.get(&id).cloned().unwrap_or_default();
                (f.name.clone(), id, callees)
            })
            .collect();
        main_roots.sort_by_key(|(_, id, _)| id.0);
        let test_roots = std::mem::take(&mut self.test_roots);
        let fn_direct_unavailable = std::mem::take(&mut self.fn_direct_unavailable_caps);
        let fn_direct_callees = std::mem::take(&mut self.fn_direct_callees);

        let mut report = |root_label: &str, root_fn: Option<DefId>, start_callees: &[DefId]| {
            let mut visited = HashSet::new();
            let mut reported = HashSet::new();
            if let Some(id) = root_fn {
                visited.insert(id);
            }
            let mut stack: Vec<DefId> = start_callees.to_vec();
            while let Some(fid) = stack.pop() {
                if !visited.insert(fid) {
                    continue;
                }
                if let Some(caps) = fn_direct_unavailable.get(&fid) {
                    let callee_name = self.hir.fns.get(&fid).map_or("?", |f| f.name.as_str());
                    for (cap, cap_span) in caps {
                        if reported.insert(cap.clone()) {
                            self.emit_unavailable_cap_provider(
                                cap,
                                *cap_span,
                                Some(format!(
                                    "no runtime provider for capability `{cap}` is available on this target yet (`{root_label}` reaches `{callee_name}`)"
                                )),
                            );
                        }
                    }
                }
                if let Some(next) = fn_direct_callees.get(&fid) {
                    stack.extend(next.iter().copied());
                }
            }
        };

        for (name, id, callees) in &main_roots {
            report(name, Some(*id), callees);
        }
        for (name, callees) in &test_roots {
            let label = format!("test \"{name}\"");
            report(&label, None, callees);
        }
    }

    pub(crate) fn check_gpu_print_reachability(&mut self) {
        let mut gpu_roots: Vec<DefId> = self
            .hir
            .fns
            .iter()
            .filter(|(_, f)| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
            .map(|(&id, _)| id)
            .collect();
        if gpu_roots.is_empty() {
            return;
        }
        gpu_roots.sort_unstable();
        #[derive(Default)]
        struct GpuScan {
            host_io_span: Option<Span>,
            extern_span: Option<Span>,
            callees: Vec<DefId>,
            direct_callees: Vec<DefId>,
        }
        fn is_extern_fn(checker: &Checker<'_>, did: DefId) -> bool {
            checker
                .hir
                .def(did)
                .is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn)
        }
        fn scan_block(checker: &Checker<'_>, block: &HirBlock, out: &mut GpuScan) {
            for s in &block.stmts {
                match &s.kind {
                    HirStmtKind::Let { init, else_branch, .. } => {
                        scan_expr(checker, init, out);
                        if let Some(eb) = else_branch {
                            scan_block(checker, eb, out);
                        }
                    }
                    HirStmtKind::Expr { expr, .. }
                    | HirStmtKind::Defer { body: expr }
                    | HirStmtKind::ErrDefer { body: expr } => {
                        scan_expr(checker, expr, out);
                    }
                    HirStmtKind::Assign { target, value, .. } => {
                        scan_expr(checker, target, out);
                        scan_expr(checker, value, out);
                    }
                    HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
                }
            }
            if let Some(t) = &block.tail {
                scan_expr(checker, t, out);
            }
        }
        fn scan_expr(checker: &Checker<'_>, expr: &HirExpr, out: &mut GpuScan) {
            match &expr.kind {
                HirExprKind::Path { res, .. } => {
                    if let Resolution::Def(did) = res {
                        if is_extern_fn(checker, *did) {
                            if out.extern_span.is_none() {
                                out.extern_span = Some(expr.span);
                            }
                        } else if checker.hir.fns.contains_key(did) {
                            out.callees.push(*did);
                        }
                    }
                }
                HirExprKind::Call { callee, args, .. } => {
                    match &callee.kind {
                        HirExprKind::Path {
                            res:
                                Resolution::Builtin(
                                    BuiltinSym::FnPrint
                                    | BuiltinSym::FnPrintln
                                    | BuiltinSym::FnDbg
                                    | BuiltinSym::FnFmtInto,
                                ),
                            ..
                        } if out.host_io_span.is_none() => {
                            out.host_io_span = Some(expr.span);
                        }
                        HirExprKind::Path {
                            res: Resolution::Def(did),
                            ..
                        } => {
                            if is_extern_fn(checker, *did) {
                                if out.extern_span.is_none() {
                                    out.extern_span = Some(expr.span);
                                }
                            } else {
                                out.callees.push(*did);
                                out.direct_callees.push(*did);
                            }
                        }
                        _ => scan_expr(checker, callee, out),
                    }
                    for a in args {
                        scan_expr(checker, &a.value, out);
                    }
                }
                HirExprKind::MethodCall { base, method, args, .. } => {
                    scan_expr(checker, base, out);
                    if let Some(base_ty) = checker.expr_types.get(&base.id) {
                        let mut resolved = checker.tctx.resolve(base_ty);
                        let owner = loop {
                            match resolved {
                                Ty::Named(did, _) => break Some(did),
                                Ty::TypeRef(inner)
                                | Ty::View(inner)
                                | Ty::MutView(inner)
                                | Ty::Owned(inner) => {
                                    resolved = checker.tctx.resolve(&inner);
                                }
                                _ => break None,
                            }
                        };
                        if let Some(owner) = owner {
                            if let Some(&tid) = checker.call_trait_ids.get(&expr.id) {
                                if let Some(cands) =
                                    checker.hir.all_trait_impl_methods.get(&(owner, method.clone()))
                                {
                                    for c in cands {
                                        if c.trait_id == tid {
                                            out.callees.push(c.fn_id);
                                            out.direct_callees.push(c.fn_id);
                                        }
                                    }
                                }
                            } else if let Some(&mid) =
                                checker.hir.inherent_methods.get(&(owner, method.clone()))
                            {
                                out.callees.push(mid);
                                out.direct_callees.push(mid);
                            } else if let Some(cands) =
                                checker.hir.all_trait_impl_methods.get(&(owner, method.clone()))
                            {
                                for c in cands {
                                    out.callees.push(c.fn_id);
                                    if cands.len() == 1 {
                                        out.direct_callees.push(c.fn_id);
                                    }
                                }
                            } else if let Some(&(_, mid)) =
                                checker.hir.trait_impl_methods.get(&(owner, method.clone()))
                            {
                                out.callees.push(mid);
                                out.direct_callees.push(mid);
                            }
                        }
                    }
                    for a in args {
                        scan_expr(checker, &a.value, out);
                    }
                }
                HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
                    scan_block(checker, b, out);
                }
                HirExprKind::If { cond, then_branch, else_branch, .. } => {
                    scan_expr(checker, cond, out);
                    scan_block(checker, then_branch, out);
                    if let Some(e) = else_branch {
                        scan_expr(checker, e, out);
                    }
                }
                HirExprKind::While { cond, body, .. } => {
                    scan_expr(checker, cond, out);
                    scan_block(checker, body, out);
                }
                HirExprKind::For { iter, body, .. } => {
                    scan_expr(checker, iter, out);
                    scan_block(checker, body, out);
                }
                HirExprKind::Match { scrutinee, arms } => {
                    scan_expr(checker, scrutinee, out);
                    for a in arms {
                        if let Some(g) = &a.guard {
                            scan_expr(checker, g, out);
                        }
                        scan_expr(checker, &a.body, out);
                    }
                }
                HirExprKind::Binary { lhs, rhs, .. } => {
                    scan_expr(checker, lhs, out);
                    scan_expr(checker, rhs, out);
                }
                HirExprKind::Unary { expr: e, .. }
                | HirExprKind::Try(e)
                | HirExprKind::Field { base: e, .. }
                | HirExprKind::TypeApply { expr: e, .. }
                | HirExprKind::Closure { body: e, .. } => {
                    scan_expr(checker, e, out);
                }
                HirExprKind::Index { base, index } => {
                    scan_expr(checker, base, out);
                    scan_expr(checker, index, out);
                }
                HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                    for e in es {
                        scan_expr(checker, e, out);
                    }
                }
                HirExprKind::StructLit { fields, rest, .. } => {
                    for (_, e, _) in fields {
                        scan_expr(checker, e, out);
                    }
                    if let Some(r) = rest {
                        scan_expr(checker, r, out);
                    }
                }
                HirExprKind::ArrayRepeat { value, count, .. } => {
                    scan_expr(checker, value, out);
                    scan_expr(checker, count, out);
                }
                HirExprKind::MapLit(entries) => {
                    for (k, v) in entries {
                        scan_expr(checker, k, out);
                        scan_expr(checker, v, out);
                    }
                }
                HirExprKind::Return(Some(e))
                | HirExprKind::Break { value: Some(e), .. }
                | HirExprKind::Yield(e) => {
                    scan_expr(checker, e, out);
                }
                HirExprKind::Range { start, end, .. } => {
                    if let Some(s) = start {
                        scan_expr(checker, s, out);
                    }
                    if let Some(e) = end {
                        scan_expr(checker, e, out);
                    }
                }
                HirExprKind::FormatString { parts } => {
                    for p in parts {
                        if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                            scan_expr(checker, inner, out);
                        }
                    }
                }
                HirExprKind::Assert { cond, message } => {
                    scan_expr(checker, cond, out);
                    if let Some(m) = message {
                        scan_expr(checker, m, out);
                    }
                }
                HirExprKind::EnumShorthand { args, .. } => {
                    for a in args.iter().flatten() {
                        scan_expr(checker, &a.value, out);
                    }
                }
                HirExprKind::Provide { providers, body } => {
                    for p in providers {
                        scan_expr(checker, p, out);
                    }
                    scan_block(checker, body, out);
                }
                HirExprKind::When { cond, then_branch, else_branch, .. } => {
                    let (take_then, take_else) = reachable_when_arms(checker.hir, expr.span, cond);
                    if take_then {
                        scan_block(checker, then_branch, out);
                    }
                    if take_else {
                        if let Some(other) = else_branch {
                            scan_expr(checker, other, out);
                        }
                    }
                }
                HirExprKind::ComptimeFor { body, .. } => scan_block(checker, body, out),
                HirExprKind::FieldProject { base, .. } => scan_expr(checker, base, out),
                HirExprKind::Literal(_)
                | HirExprKind::Continue { .. }
                | HirExprKind::Break { value: None, .. }
                | HirExprKind::Return(None)
                | HirExprKind::Error => {}
            }
        }
        fn find_cycle(
            node: DefId,
            adj: &HashMap<DefId, Vec<DefId>>,
            color: &mut HashMap<DefId, u8>,
        ) -> Option<DefId> {
            color.insert(node, 1);
            if let Some(nexts) = adj.get(&node) {
                for &n in nexts {
                    match color.get(&n).copied().unwrap_or(0) {
                        1 => return Some(n),
                        0 => {
                            if let Some(cyc) = find_cycle(n, adj, color) {
                                return Some(cyc);
                            }
                        }
                        _ => {}
                    }
                }
            }
            color.insert(node, 2);
            None
        }
        for root in gpu_roots {
            let Some(root_fn) = self.hir.fns.get(&root) else { continue };
            let root_name = root_fn.name.as_str();
            let root_is_gpu_stage = root_fn.attrs.gpu_stage.is_some();
            let mut visited = HashSet::new();
            let mut stack = vec![root];
            let mut adj: HashMap<DefId, Vec<DefId>> = HashMap::new();
            visited.insert(root);
            while let Some(fid) = stack.pop() {
                let Some(f) = self.hir.fns.get(&fid) else { continue };
                if !f.needs.is_empty() {
                    let msg = if fid == root {
                        format!(
                            "@gpu function `{root_name}` cannot declare capabilities {:?} (missing feature: host_capabilities)",
                            f.needs
                        )
                    } else {
                        format!(
                            "@gpu function `{root_name}` reaches `{}` which declares capabilities {:?} (missing feature: host_capabilities)",
                            f.name, f.needs
                        )
                    };
                    self.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E_GPU_EFFECT")
                            .with_primary(f.span, "forbidden host capability in `@gpu` call graph")
                            .with_note("missing_feature=host_capabilities"),
                    );
                } else if self
                    .inferred_caps
                    .get(&fid)
                    .is_some_and(|caps| !caps.is_empty())
                {
                    let caps = &self.inferred_caps[&fid];
                    let msg = if fid == root {
                        format!(
                            "@gpu function `{root_name}` requires inferred capabilities {caps:?} (missing feature: host_capabilities)"
                        )
                    } else {
                        format!(
                            "@gpu function `{root_name}` reaches `{}` which requires inferred capabilities {caps:?} (missing feature: host_capabilities)",
                            f.name
                        )
                    };
                    self.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E_GPU_EFFECT")
                            .with_primary(f.span, "forbidden host capability in `@gpu` call graph")
                            .with_note("missing_feature=host_capabilities"),
                    );
                }
                let Some(body) = &f.body else { continue };
                let mut scan = GpuScan::default();
                scan_block(self, body, &mut scan);
                if fid != root || !root_is_gpu_stage {
                    if let Some(sp) = scan.host_io_span {
                        let msg = if fid == root {
                            format!(
                                "@gpu function `{root_name}` cannot perform host I/O (`print`/`println`/`dbg`/`fmt_into`) (missing feature: host_io)"
                            )
                        } else {
                            format!(
                                "@gpu function `{root_name}` transitively reaches host I/O (`print`/`println`/`dbg`/`fmt_into`) in `{}`",
                                f.name
                            )
                        };
                        self.diagnostics.push(
                            Diagnostic::error(msg)
                                .with_code("E_GPU_EFFECT")
                                .with_primary(sp, "forbidden host I/O reachable from `@gpu`")
                                .with_note("missing_feature=host_io"),
                        );
                    }
                }
                if let Some(sp) = scan.extern_span {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "@gpu function `{root_name}` cannot call `extern \"c\"` function from `{}` (missing feature: host_ffi)",
                            f.name
                        ))
                        .with_code("E_GPU_ILLEGAL_OP")
                        .with_primary(sp, "forbidden host FFI call reachable from `@gpu`")
                        .with_note("missing_feature=host_ffi"),
                    );
                }
                adj.insert(fid, scan.direct_callees);
                for cid in scan.callees {
                    if visited.insert(cid) {
                        stack.push(cid);
                    }
                }
            }
            let mut color = HashMap::new();
            if let Some(cyc) = find_cycle(root, &adj, &mut color) {
                if let Some(cyc_fn) = self.hir.fns.get(&cyc) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "@gpu entry `{root_name}` reaches recursive call involving `{}` (missing feature: recursion)",
                            cyc_fn.name
                        ))
                        .with_code("E_GPU_RECURSION")
                        .with_primary(cyc_fn.span, "recursion is illegal in `@gpu` call graphs")
                        .with_note("missing_feature=recursion"),
                    );
                }
            }
        }
    }

}

#[cfg(test)]
mod tests;
