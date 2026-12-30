//! Pure VM-backed `comptime { ... }` block lowering and value materialization (`L08`).
use super::*;

impl MirLowerCtx<'_> {
    #[inline(never)]
    pub(super) fn lower_comptime_block(
        &mut self,
        bc: &mut BodyCtx,
        expr_id: HirId,
        body: &HirBlock,
        span: MirSpan,
    ) -> Operand {
        let blame_span = body.span;
        if self.comptime_depth >= crate::comptime_eval::COMPTIME_MAX_DEPTH {
            let mut trace = self.comptime_trace.clone();
            trace.push(format!("comptime block at {}..{}", blame_span.start, blame_span.end));
            self.diagnostics.push(crate::comptime_eval::comptime_error(
                format!(
                    "comptime evaluation exceeded max depth ({})",
                    crate::comptime_eval::COMPTIME_MAX_DEPTH
                ),
                blame_span,
                trace,
            ));
            return Operand::Const(ConstValue::Unit);
        }

        let checked_ty = self.check.expr_types.get(&expr_id).cloned().unwrap_or(Ty::Unit);
        let checked_ty = slime_check::ty::subst_ty(&checked_ty, &self.type_args);
        let mir_ty = self.lower_checked_ty(&checked_ty);

        // Reject runtime local captures and collect declared resource hashes from reachable embeds.
        let mut resource_hashes = std::collections::BTreeMap::new();
        let mut seen_fns = std::collections::HashSet::new();
        let declared = crate::current_declared_resources();
        if let Err(diag) = self.validate_comptime_block_hir(
            body,
            &bc.locals,
            declared.as_ref(),
            &mut resource_hashes,
            &mut seen_fns,
        ) {
            self.diagnostics.push(*diag);
            return Operand::Const(ConstValue::Unit);
        }

        self.comptime_depth += 1;
        self.comptime_trace
            .push(format!("comptime block at {}..{}", blame_span.start, blame_span.end));

        let synth_name = format!("__slime_comptime_{}", self.synth_counter);
        self.synth_counter = self.synth_counter.wrapping_add(1);
        let mut synth_fn = Function::new(synth_name.clone(), mir_ty.clone(), span);
        let entry = synth_fn.add_block();
        synth_fn.entry_block = entry;
        let mut sub_bc = BodyCtx::empty(synth_fn, entry);
        sub_bc.owned_scopes.push(Vec::new());

        let prev_diags = self.diagnostics.len();
        let ret_op = self.lower_block_with_root(&mut sub_bc, body, None, true);
        if self.diagnostics.len() > prev_diags {
            self.comptime_trace.pop();
            self.comptime_depth -= 1;
            return Operand::Const(ConstValue::Unit);
        }
        if !sub_bc.terminated {
            sub_bc.func.block_mut(sub_bc.cur_block).set_term(Terminator::Return {
                value: ret_op.unwrap_or(Operand::Const(ConstValue::Unit)),
                span,
            });
        }

        // Ensure forward-declared pure callees have MIR bodies before VM evaluation.
        let mut ensured = std::collections::HashSet::new();
        loop {
            let probe_id = self.module.add_function(sub_bc.func);
            let missing: Vec<(DefId, FuncId)> =
                crate::comptime_eval::reachable_funcs(&self.module, probe_id)
                    .into_iter()
                    .filter(|&fid| fid != probe_id && ensured.insert(fid))
                    .filter(|&fid| {
                        self.module.functions.get(fid.index()).is_some_and(|f| {
                            f.blocks.is_empty() && f.intrinsic.is_none() && f.extern_c.is_none()
                        })
                    })
                    .filter_map(|fid| {
                        self.func_map
                            .iter()
                            .find(|(_, &mapped)| mapped == fid)
                            .map(|(&did, _)| (did, fid))
                    })
                    .collect();
            sub_bc.func = self.module.functions.pop().expect("probe func");
            if missing.is_empty() {
                break;
            }
            let saved_fuel = self.comptime_fuel_used;
            for (did, fid) in missing {
                if let Some(hfn) = self.hir.fns.get(&did) {
                    if let Some(hbody) = &hfn.body {
                        self.lower_fn_body(hfn, fid, hbody);
                    }
                }
            }
            self.comptime_fuel_used = saved_fuel;
        }

        self.module.add_function(sub_bc.func);
        let eval_res = crate::comptime_eval::eval_pure_mir(
            &self.module,
            &synth_name,
            self.check.pointer_width,
            &resource_hashes,
            crate::comptime_eval::ComptimeLimits::default(),
            blame_span,
            &self.comptime_trace,
        );
        self.module.functions.pop();
        self.comptime_trace.pop();
        self.comptime_depth -= 1;

        let (val, meta) = match eval_res {
            Ok(ok) => ok,
            Err(d) => {
                self.diagnostics.push(*d);
                return Operand::Const(ConstValue::Unit);
            }
        };

        if matches!(checked_ty, Ty::Int(IntTy::Usize)) {
            if let slime_vm::Value::U64(n) = val {
                if let Err(d) = crate::comptime_eval::check_target_usize(
                    n,
                    self.check.pointer_width,
                    blame_span,
                ) {
                    self.diagnostics.push(*d);
                    return Operand::Const(ConstValue::Unit);
                }
            }
        }

        self.module.comptime_stats.evaluations =
            self.module.comptime_stats.evaluations.saturating_add(1);
        if meta.cache_hit {
            self.module.comptime_stats.cache_hits =
                self.module.comptime_stats.cache_hits.saturating_add(1);
        }
        self.module.comptime_stats.total_steps = self
            .module
            .comptime_stats
            .total_steps
            .saturating_add(meta.steps);
        self.module.comptime_stats.peak_memory_bytes =
            self.module.comptime_stats.peak_memory_bytes.max(meta.memory_bytes);
        self.module.comptime_stats.max_depth =
            self.module.comptime_stats.max_depth.max(self.comptime_depth as u32);
        self.module.comptime_origins.push(slime_mir::ops::ComptimeOrigin {
            kind: "comptime_block".to_owned(),
            name: synth_name,
            target: None,
            decl_span: span,
            expanded_span: span,
            depth: self.comptime_depth as u32,
            steps: meta.steps,
            memory_bytes: meta.memory_bytes,
            output_bytes: 0,
            cache_key: meta.cache_key,
            cache_hit: meta.cache_hit,
        });

        self.materialize_vm_value(bc, &mir_ty, &val, span)
    }

    #[inline(never)]
    fn validate_comptime_block_hir(
        &self,
        block: &HirBlock,
        outer_locals: &HashMap<HirLocalId, LocalId>,
        declared_resources: Option<&std::collections::BTreeSet<String>>,
        resource_hashes: &mut std::collections::BTreeMap<String, String>,
        seen_fns: &mut std::collections::HashSet<DefId>,
    ) -> Result<(), Box<Diagnostic>> {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let { init, else_branch, .. } => {
                    self.validate_comptime_expr_hir(
                        init,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    if let Some(eb) = else_branch {
                        self.validate_comptime_block_hir(
                            eb,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.validate_comptime_expr_hir(
                        target,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    self.validate_comptime_expr_hir(
                        value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::Expr { expr, .. } => {
                    self.validate_comptime_expr_hir(
                        expr,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::Defer { body } | HirStmtKind::ErrDefer { body } => {
                    self.validate_comptime_expr_hir(
                        body,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.validate_comptime_expr_hir(
                tail,
                outer_locals,
                declared_resources,
                resource_hashes,
                seen_fns,
            )?;
        }
        Ok(())
    }

    #[inline(never)]
    fn validate_comptime_expr_hir(
        &self,
        expr: &HirExpr,
        outer_locals: &HashMap<HirLocalId, LocalId>,
        declared_resources: Option<&std::collections::BTreeSet<String>>,
        resource_hashes: &mut std::collections::BTreeMap<String, String>,
        seen_fns: &mut std::collections::HashSet<DefId>,
    ) -> Result<(), Box<Diagnostic>> {
        fn norm_res(raw: &str) -> String {
            let s = raw.replace('\\', "/");
            s.strip_prefix("./").unwrap_or(&s).to_owned()
        }
        match &expr.kind {
            HirExprKind::Path { res: Resolution::Local(lid), segments, .. } => {
                if outer_locals.contains_key(lid) && !self.comptime_bindings.contains_key(lid) {
                    let name = segments.last().map(|s| s.as_str()).unwrap_or("_");
                    return Err(Box::new(crate::comptime_eval::comptime_error(
                        format!("comptime block cannot capture runtime local `{name}`"),
                        expr.span,
                        self.comptime_trace.clone(),
                    )));
                }
            }
            HirExprKind::Path { res: Resolution::Def(did), .. } => {
                if seen_fns.insert(*did) {
                    if let Some(f) = self.hir.fns.get(did) {
                        if let Some(fb) = &f.body {
                            let empty = HashMap::new();
                            self.validate_comptime_block_hir(
                                fb,
                                &empty,
                                declared_resources,
                                resource_hashes,
                                seen_fns,
                            )?;
                        }
                    }
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if matches!(
                    &callee.kind,
                    HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::FnEmbed), .. }
                ) {
                    if let Some(arg) = args.first() {
                        if let HirExprKind::Literal(
                            Literal::String(raw) | Literal::RawString { value: raw, .. },
                        ) = &arg.value.kind
                        {
                            let normalized = norm_res(raw);
                            let allowed = declared_resources.is_some_and(|set| {
                                set.iter().any(|p| norm_res(p) == normalized)
                            });
                            if !allowed {
                                let msg = if declared_resources.is_some() {
                                    format!(
                                        "comptime read of `{normalized}` is not listed in `slime.toml` `resources`"
                                    )
                                } else {
                                    format!(
                                        "comptime read of `{normalized}` requires declaring it in `slime.toml` `resources`"
                                    )
        };
                                return Err(Box::new(crate::comptime_eval::comptime_error(
                                    msg,
                                    arg.span,
                                    vec!["no ambient filesystem access allowed in comptime".to_owned()],
                                )));
                            }
                            let root = self
                                .hir
                                .source_roots
                                .get(&arg.span.file)
                                .or(self.embed_root.as_ref())
                                .map(std::path::PathBuf::as_path);
                            let path = slime_check::validate_embed_path(raw, root).map_err(|e| {
                                Box::new(crate::comptime_eval::comptime_error(
                                    format!("invalid comptime resource `{normalized}`: {e}"),
                                    arg.span,
                                    vec![],
                                ))
                            })?;
                            let bytes = std::fs::read(&path).map_err(|e| {
                                Box::new(crate::comptime_eval::comptime_error(
                                    format!("cannot read comptime resource `{normalized}`: {e}"),
                                    arg.span,
                                    vec![],
                                ))
                            })?;
                            resource_hashes.insert(
                                normalized,
                                crate::comptime_eval::sha256_hex(&bytes),
                            );
                        }
                    }
                }
                self.validate_comptime_expr_hir(
                    callee,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::MethodCall { base, args, .. } => {
                self.validate_comptime_expr_hir(
                    base,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
                self.validate_comptime_block_hir(
                    b,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::ComptimeFor { body: b, .. } => {
                self.validate_comptime_block_hir(
                    b,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::If { cond, then_branch, else_branch, .. } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    then_branch,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                if let Some(eb) = else_branch {
                    self.validate_comptime_expr_hir(
                        eb,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::For { iter, body, .. } => {
                self.validate_comptime_expr_hir(
                    iter,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.validate_comptime_expr_hir(
                    scrutinee,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.validate_comptime_expr_hir(
                            g,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                    self.validate_comptime_expr_hir(
                        &arm.body,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                self.validate_comptime_expr_hir(
                    lhs,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                self.validate_comptime_expr_hir(
                    rhs,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.validate_comptime_expr_hir(
                        s,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                if let Some(e) = end {
                    self.validate_comptime_expr_hir(
                        e,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::Field { base: inner, .. }
            | HirExprKind::FieldProject { base: inner, .. }
            | HirExprKind::TypeApply { expr: inner, .. }
            | HirExprKind::Try(inner)
            | HirExprKind::Closure { body: inner, .. } => {
                self.validate_comptime_expr_hir(
                    inner,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Array(xs) | HirExprKind::Tuple(xs) => {
                for x in xs {
                    self.validate_comptime_expr_hir(
                        x,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.validate_comptime_expr_hir(
                        k,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                    self.validate_comptime_expr_hir(
                        v,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, v, _) in fields {
                    self.validate_comptime_expr_hir(
                        v,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                if let Some(r) = rest {
                    self.validate_comptime_expr_hir(
                        r,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    self.validate_comptime_expr_hir(
                        &a.value,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::Return(Some(e)) | HirExprKind::Break { value: Some(e), .. } => {
                self.validate_comptime_expr_hir(
                    e,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            HirExprKind::Assert { cond, message } => {
                self.validate_comptime_expr_hir(
                    cond,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
                if let Some(m) = message {
                    self.validate_comptime_expr_hir(
                        m,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.validate_comptime_expr_hir(
                            inner,
                            outer_locals,
                            declared_resources,
                            resource_hashes,
                            seen_fns,
                        )?;
                    }
                }
            }
            HirExprKind::Provide { providers, body } => {
                for p in providers {
                    self.validate_comptime_expr_hir(
                        p,
                        outer_locals,
                        declared_resources,
                        resource_hashes,
                        seen_fns,
                    )?;
                }
                self.validate_comptime_block_hir(
                    body,
                    outer_locals,
                    declared_resources,
                    resource_hashes,
                    seen_fns,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    #[inline(never)]
    fn materialize_vm_value(
        &mut self,
        bc: &mut BodyCtx,
        ty: &Type,
        val: &slime_vm::Value,
        span: MirSpan,
    ) -> Operand {
        use slime_vm::{ColumnData, Value};
        match (ty, val) {
            (Type::Unit, Value::Unit) => Operand::Const(ConstValue::Unit),
            (Type::Bool, Value::Bool(b)) => Operand::Const(ConstValue::Bool(*b)),
            (Type::I32, Value::I32(v)) => Operand::Const(ConstValue::I32(*v)),
            (Type::I64, Value::I64(v)) => Operand::Const(ConstValue::I64(*v)),
            (Type::U32, Value::U32(v)) => Operand::Const(ConstValue::U32(*v)),
            (Type::U64, Value::U64(v)) => Operand::Const(ConstValue::U64(*v)),
            (Type::F32, Value::F32(v)) => Operand::Const(ConstValue::F32(*v)),
            (Type::F64, Value::F64(v)) => Operand::Const(ConstValue::F64(*v)),
            (Type::Vec2, Value::Vec2(v)) => bc.value(
                Type::Vec2,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec2,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Vec3, Value::Vec3(v)) => bc.value(
                Type::Vec3,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec3,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Vec4, Value::Vec4(v)) => bc.value(
                Type::Vec4,
                Rvalue::Aggregate {
                    kind: AggregateKind::Vec4,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Mat4, Value::Mat4(v)) => bc.value(
                Type::Mat4,
                Rvalue::Aggregate {
                    kind: AggregateKind::Mat4,
                    operands: v.iter().map(|&f| Operand::Const(ConstValue::F32(f))).collect(),
                },
                span,
            ),
            (Type::Tuple(tys), Value::Tuple(items)) => {
                let ops = tys
                    .iter()
                    .zip(items.iter())
                    .map(|(t, it)| self.materialize_vm_value(bc, t, it, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Tuple, operands: ops },
                    span,
                )
            }
            (Type::Array(elem_ty, _), Value::Array(items)) => {
                let elem = (**elem_ty).clone();
                let ops = items
                    .iter()
                    .map(|it| self.materialize_vm_value(bc, &elem, it, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Array(elem), operands: ops },
                    span,
                )
            }
            (Type::Struct(sid), Value::Struct { id, fields }) => {
                let field_tys: Vec<Type> = self.module.structs[sid.index()]
                    .fields
                    .iter()
                    .map(|f| f.ty.clone())
                    .collect();
                let ops = field_tys
                    .iter()
                    .zip(fields.iter())
                    .map(|(ft, fv)| self.materialize_vm_value(bc, ft, fv, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate { kind: AggregateKind::Struct(*id), operands: ops },
                    span,
                )
            }
            (Type::Enum(eid), Value::Enum { id, variant, payload }) => {
                let pay_tys: Vec<Type> = self.module.enums[eid.index()]
                    .variants
                    .get(*variant as usize)
                    .map(|v| v.payload.clone())
                    .unwrap_or_default();
                let ops = pay_tys
                    .iter()
                    .zip(payload.iter())
                    .map(|(pt, pv)| self.materialize_vm_value(bc, pt, pv, span))
                    .collect();
                bc.value(
                    ty.clone(),
                    Rvalue::Aggregate {
                        kind: AggregateKind::Enum { enum_id: *id, variant: *variant },
                        operands: ops,
                    },
                    span,
                )
            }
            (Type::Table(tid), Value::Table(tbl)) => {
                let elem_ty = self.module.table_types[tid.index()].elem_ty.clone();
                let (_, table_id) = self.ensure_table_type(elem_ty.clone());
                let len = tbl.dense_to_slot.len() as u32;
                let loc = bc.new_temp(ty.clone(), span);
                bc.emit(Statement::Assign {
                    place: Place::local(loc),
                    rvalue: Rvalue::TableNew {
                        table_id,
                        capacity: Operand::Const(ConstValue::U32(len)),
                    },
                    span,
                });
                let col_at = |col: &ColumnData, idx: usize| -> Value {
                    match col {
                        ColumnData::Unit(_) => Value::Unit,
                        ColumnData::Bool(v) => Value::Bool(v[idx]),
                        ColumnData::I32(v) => Value::I32(v[idx]),
                        ColumnData::I64(v) => Value::I64(v[idx]),
                        ColumnData::U32(v) => Value::U32(v[idx]),
                        ColumnData::U64(v) => Value::U64(v[idx]),
                        ColumnData::F32(v) => Value::F32(v[idx]),
                        ColumnData::F64(v) => Value::F64(v[idx]),
                        ColumnData::Vec2(v) => Value::Vec2(v[idx]),
                        ColumnData::Vec3(v) => Value::Vec3(v[idx]),
                        ColumnData::Vec4(v) => Value::Vec4(v[idx]),
                        ColumnData::Mat4(v) => Value::Mat4(v[idx]),
                        ColumnData::Generic(v) => v[idx].clone(),
                    }
        };
                for dense_idx in 0..tbl.dense_to_slot.len() {
                    let row_val = match &elem_ty {
                        Type::Struct(sid)
                            if tbl.columns.len() == self.module.structs[sid.index()].fields.len() =>
                        {
                            Value::Struct {
                                id: *sid,
                                fields: tbl.columns.iter().map(|c| col_at(c, dense_idx)).collect(),
                            }
                        }
                        _ => col_at(&tbl.columns[0], dense_idx),
        };
                    let row_op = self.materialize_vm_value(bc, &elem_ty, &row_val, span);
                    let _ = bc.value(
                        Type::Handle(table_id),
                        Rvalue::TableInsert { table: Place::local(loc), value: row_op },
                        span,
                    );
                }
                Operand::Move(Place::local(loc))
            }
            _ => {
                let src_span = SrcSpan::new(slime_diagnostics::FileId(span.file), span.start, span.end);
                self.diagnostics.push(crate::comptime_eval::comptime_error(
                    "cannot materialize comptime value".to_owned(),
                    src_span,
                    self.comptime_trace.clone(),
                ));
                Operand::Const(ConstValue::Unit)
            }
        }
    }
}
