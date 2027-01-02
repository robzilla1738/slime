use super::*;

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_all_bodies_same_bindings(
        &mut self,
        same: &mut MirSameBindings<'_>,
        allowed: &[bool],
        all_allowed: bool,
        reused: &mut Vec<FuncId>,
    ) {
        let hir = self.hir;
        let mut entries: Vec<(DefId, FuncId)> =
            self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
        entries.sort_by_key(|(d, _)| d.0);
        let mut prev_slots: Vec<Option<Function>> =
            std::mem::take(&mut same.previous.functions)
                .into_iter()
                .map(Some)
                .collect();
        let has_asserts = !same.previous.assertion_messages.is_empty();
        let suffix_new_start = i64::from(same.edit_old_range.end) + same.byte_delta;
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if same.definitions.contains(&did) && allowed.get(fid.index()).copied().unwrap_or(false) {
                let old_src_span = if hfn.span.end <= same.edit_old_range.start {
                    Some(hfn.span)
                } else if i64::from(hfn.span.start) >= suffix_new_start {
                    let s = i64::from(hfn.span.start) - same.byte_delta;
                    let e = i64::from(hfn.span.end) - same.byte_delta;
                    (s >= 0 && e >= s && e <= i64::from(u32::MAX))
                        .then(|| SrcSpan::new(hfn.span.file, s as u32, e as u32))
                } else {
                    None
                };
                if let Some(old_src_span) = old_src_span {
                    let old_span = Self::mir_span(old_src_span);
                    if prev_slots
                        .get(fid.index())
                        .and_then(|slot| slot.as_ref())
                        .is_some_and(|prev| prev.span == old_span)
                    {
                        if let Some(mut function) = prev_slots[fid.index()].take() {
                            let new_span = Self::mir_span(hfn.span);
                            let callees_ok = all_allowed || function.has_allowed_func_ids(allowed);
                            if callees_ok
                                && (old_span.is_synthetic() || function.all_spans_within(old_span))
                                && function.relocate_source_spans_in_place(old_span, new_span)
                                && registered_function_matches(
                                    &function,
                                    &self.module.functions[fid.index()],
                                )
                            {
                                if has_asserts {
                                    for (span, message) in
                                        same.previous.assertion_messages.range(old_span..)
                                    {
                                        if span.start >= old_span.end
                                            || span.end > old_span.end
                                            || span.file != old_span.file
                                        {
                                            break;
                                        }
                                        let start = new_span.start + (span.start - old_span.start);
                                        let end = new_span.start + (span.end - old_span.start);
                                        self.module.assertion_messages.insert(
                                            MirSpan::new(new_span.file, start, end),
                                            message.clone(),
                                        );
                                    }
                                }
                                self.module.functions[fid.index()] = function;
                                reused.push(fid);
                                continue;
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    pub(crate) fn lower_all_bodies_owned(
        &mut self,
        reuse: Option<(&mut MirReuseOwned<'_>, &MirFunctionIdsMeta)>,
        reused: &mut Vec<FuncId>,
    ) {
        let hir = self.hir;
        let entries: Vec<(DefId, FuncId)> = {
            let mut v: Vec<_> = self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
            v.sort_by_key(|(d, _)| d.0);
            v
        };
        let Some((old, ids)) = reuse else {
            for (did, fid) in entries {
                if let Some(body) = &hir.fns[&did].body {
                    self.lower_fn_body(&hir.fns[&did], fid, body);
                }
            }
            return;
        };
        let mut prev_slots: Vec<Option<Function>> =
            std::mem::take(&mut old.previous.functions)
                .into_iter()
                .map(Some)
                .collect();
        let has_asserts = !old.previous.assertion_messages.is_empty();
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if old.definitions.contains(&did) {
                let (old_fid, old_src_span, map_opt) = match ids {
                    MirFunctionIdsMeta::Identity { old_spans } => {
                        (Some(fid), old_spans.get(fid.index()).copied(), None)
                    }
                    MirFunctionIdsMeta::Mapped {
                        old_to_new,
                        old_by_new,
                        old_spans,
                    } => {
                        let of = old_by_new.get(&fid).copied();
                        let os = of.and_then(|id| old_spans.get(id.index()).copied());
                        (of, os, Some(old_to_new))
                    }
                };
                if let (Some(old_fid), Some(old_src_span)) = (old_fid, old_src_span) {
                    let old_source =
                        old.previous_text.get(old_src_span.start as usize..old_src_span.end as usize);
                    let new_source = old.text.get(hfn.span.start as usize..hfn.span.end as usize);
                    if old_source.is_some() && old_source == new_source {
                        if let Some(slot) = prev_slots.get_mut(old_fid.index()) {
                            if let Some(mut function) = slot.take() {
                                let old_span = Self::mir_span(old_src_span);
                                let new_span = Self::mir_span(hfn.span);
                                let remap_ok = match map_opt {
                                    None => true,
                                    Some(map) => function.remap_function_ids(fid, map).is_some(),
                                };
                                if (old_span.is_synthetic() || function.all_spans_within(old_span))
                                    && function.relocate_source_spans_in_place(old_span, new_span)
                                    && remap_ok
                                    && registered_function_matches(
                                        &function,
                                        &self.module.functions[fid.index()],
                                    )
                                {
                                    if has_asserts {
                                        for (span, message) in
                                            old.previous.assertion_messages.range(old_span..)
                                        {
                                            if span.start >= old_span.end
                                                || span.end > old_span.end
                                                || span.file != old_span.file
                                            {
                                                break;
                                            }
                                            let start = new_span.start + (span.start - old_span.start);
                                            let end = new_span.start + (span.end - old_span.start);
                                            self.module.assertion_messages.insert(
                                                MirSpan::new(new_span.file, start, end),
                                                message.clone(),
                                            );
                                        }
                                    }
                                    self.module.functions[fid.index()] = function;
                                    reused.push(fid);
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    pub(crate) fn lower_all_bodies(&mut self, reuse: Option<(&MirReuse<'_>, &MirFunctionIds<'_>)>, reused: &mut Vec<FuncId>) {
        // Keep this reference independent of the mutable lowering context so
        // full rebuilds can read HIR bodies without cloning every function.
        let hir = self.hir;
        let entries: Vec<(DefId, FuncId)> = {
            let mut v: Vec<_> = self.func_map.iter().map(|(&d, &f)| (d, f)).collect();
            v.sort_by_key(|(d, _)| d.0);
            v
        };
        for (did, fid) in entries {
            let hfn = &hir.fns[&did];
            if let Some((old, ids)) = reuse.filter(|(old, _)| old.definitions.contains(&did)) {
                let previous = ids.old_hir.get(&fn_key_for_mir(hir, hfn)).copied();
                let previous_fn = ids.old_by_new.get(&fid)
                    .and_then(|id| old.previous.functions.get(id.index()));
                if let (Some(previous), Some(previous_fn)) = (previous, previous_fn) {
                    let old_source = old.previous_text.get(previous.span.start as usize..previous.span.end as usize);
                    let new_source = old.text.get(hfn.span.start as usize..hfn.span.end as usize);
                    if old_source.is_some() && old_source == new_source {
                        let old_span = Self::mir_span(previous.span);
                        let new_span = Self::mir_span(hfn.span);
                        if let Some(mut function) = (old_span.is_synthetic() || previous_fn.all_spans_within(old_span))
                            .then(|| previous_fn.relocated_source_spans(old_span, new_span))
                            .flatten()
                        {
                            if function.remap_function_ids(fid, &ids.old_to_new).is_some()
                                && registered_function_matches(&function, &self.module.functions[fid.index()]) {
                                for (span, message) in old.previous.assertion_messages.range(old_span..) {
                                    if span.start >= old_span.end || span.end > old_span.end
                                        || span.file != old_span.file {
                                        break;
                                    }
                                    let start = new_span.start + (span.start - old_span.start);
                                    let end = new_span.start + (span.end - old_span.start);
                                    self.module.assertion_messages.insert(
                                        MirSpan::new(new_span.file, start, end), message.clone(),
                                    );
                                }
                                self.module.functions[fid.index()] = function;
                                reused.push(fid);
                                continue;
                            }
                        }
                    }
                }
            }
            if let Some(body) = &hfn.body {
                self.lower_fn_body(hfn, fid, body);
            }
        }
    }

    pub(crate) fn lower_forall_ty(
        &self,
        ty: &Ty,
        visited: &mut std::collections::HashSet<DefId>,
    ) -> Option<(String, slime_mir::ForallType)> {
        use slime_mir::{ForallType, ForallVariantDef};
        match ty {
            Ty::Unit => Some(("()".into(), ForallType::Unit)),
            Ty::Bool => Some(("bool".into(), ForallType::Bool)),
            Ty::Int(IntTy::I8) => Some(("i8".into(), ForallType::I8)),
            Ty::Int(IntTy::I16) => Some(("i16".into(), ForallType::I16)),
            Ty::Int(IntTy::I32) => Some(("i32".into(), ForallType::I32)),
            Ty::Int(IntTy::I64) => Some(("i64".into(), ForallType::I64)),
            Ty::Int(IntTy::Isize) => Some(("isize".into(), ForallType::Isize)),
            Ty::Int(IntTy::U8) => Some(("u8".into(), ForallType::U8)),
            Ty::Int(IntTy::U16) => Some(("u16".into(), ForallType::U16)),
            Ty::Int(IntTy::U32) => Some(("u32".into(), ForallType::U32)),
            Ty::Int(IntTy::U64) => Some(("u64".into(), ForallType::U64)),
            Ty::Int(IntTy::Usize) => Some(("usize".into(), ForallType::Usize)),
            Ty::Float(FloatTy::F32) => Some(("f32".into(), ForallType::F32)),
            Ty::Float(FloatTy::F64) => Some(("f64".into(), ForallType::F64)),
            Ty::String => Some(("String".into(), ForallType::String)),
            Ty::VecList(elem) => {
                let (en, et) = self.lower_forall_ty(elem, visited)?;
                Some((format!("Vec<{en}>"), ForallType::Vec(Box::new(et))))
            }
            Ty::Array(elem, Some(slime_check::ConstLen::Value(n))) => {
                let (en, et) = self.lower_forall_ty(elem, visited)?;
                Some((format!("[{en}; {n}]"), ForallType::Array(Box::new(et), *n)))
            }
            Ty::Named(def_id, args) if args.is_empty() => {
                if !visited.insert(*def_id) {
                    return None;
                }
                let out = if let Some(s) = self.hir.structs.get(def_id) {
                    let mut fields = Vec::with_capacity(s.fields.len());
                    for f in &s.fields {
                        let fty = slime_check::resolve_hir_type(self.hir, &f.ty);
                        let (_, ft) = self.lower_forall_ty(&fty, visited)?;
                        fields.push((f.name.clone(), ft));
                    }
                    Some((
                        s.name.clone(),
                        ForallType::Struct {
                            name: s.name.clone(),
                            is_copy: s.attrs.is_copy,
                            fields,
                        },
                    ))
                } else if let Some(e) = self.hir.enums.get(def_id) {
                    let mut variants = Vec::with_capacity(e.variants.len());
                    for v in &e.variants {
                        let mut payload = Vec::new();
                        match &v.kind {
                            slime_hir::HirVariantKind::Unit => {}
                            slime_hir::HirVariantKind::Tuple(ts) => {
                                for t in ts {
                                    let pt = slime_check::resolve_hir_type(self.hir, t);
                                    payload.push(self.lower_forall_ty(&pt, visited)?.1);
                                }
                            }
                            slime_hir::HirVariantKind::Struct(fs) => {
                                for f in fs {
                                    let pt = slime_check::resolve_hir_type(self.hir, &f.ty);
                                    payload.push(self.lower_forall_ty(&pt, visited)?.1);
                                }
                            }
                        }
                        variants.push(ForallVariantDef {
                            name: v.name.clone(),
                            payload,
                        });
                    }
                    Some((
                        e.name.clone(),
                        ForallType::Enum {
                            name: e.name.clone(),
                            variants,
                        },
                    ))
                } else {
                    None
                };
                visited.remove(def_id);
                out
            }
            _ => None,
        }
    }

    pub(crate) fn lower_tests(&mut self) {
        let hir = self.hir;
        for (idx, t) in hir.tests.iter().enumerate() {
            if t.when_cond
                .as_ref()
                .is_some_and(|c| !c.eval(self.target_ctx_for_file(t.span.file)))
            {
                continue;
            }
            let slug: String = t
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                .collect();
            let name = format!("__test_{idx}_{slug}");
            let span = Self::mir_span(t.span);
            let mut func = Function::new(name.clone(), Type::Unit, span);
            func.is_pub = true;
            func.needs = CapabilitySet::from_names(t.needs.iter().cloned());
            collect_provided_caps_block(&t.body, &mut func.needs);
            if block_uses_host_replay(&t.body)
                || self.module.functions.iter().any(|f| f.needs.contains("Replay"))
            {
                func.needs.insert("Replay");
            }
            let mut param_locals = Vec::with_capacity(t.params.len());
            let mut forall_params = Vec::with_capacity(t.params.len());
            for p in &t.params {
                let checked_ty = slime_check::resolve_hir_type(hir, &p.ty);
                let mir_ty = self.lower_hir_type(&p.ty);
                let ml = func.add_param(p.name.clone(), mir_ty, false, Self::mir_span(p.span));
                param_locals.push((p.local, ml));
                let mut visited = std::collections::HashSet::new();
                if let Some((source_type, fty)) = self.lower_forall_ty(&checked_ty, &mut visited) {
                    forall_params.push(slime_mir::ForallParam {
                        name: p.name.clone(),
                        source_type,
                        ty: fty,
                    });
                }
            }
            let entry = func.add_block();
            func.entry_block = entry;
            let mut bc = BodyCtx {
                func,
                cur_block: entry,
                float_scratch: None,
                locals: HashMap::new(),
                selectors: HashMap::new(),
                callbacks: HashMap::new(),
                template_aliases: HashMap::new(),
                row_overrides: HashMap::new(),
                columns_view_origins: HashMap::new(),
                is_ref_param: HashMap::new(),
                loop_stack: Vec::new(),
                terminated: false,
                task_worker: false,
            active_task_scope: None,
                fixed_clock: None,
                temp_counter: 0,
                owned_scopes: vec![Vec::new()],
                scope_drop_locals: Vec::new(),
                moved_owned: std::collections::HashSet::new(),
                secret_hir_locals: std::collections::HashSet::new(),
                conc_locals: HashMap::new(),
                yield_stub: None,
            yield_defers: Vec::new(),
            };
            for (hl, ml) in param_locals {
                bc.locals.insert(hl, ml);
            }
            self.comptime_fuel_used = 0;
            let _ = self.lower_block_with_root(&mut bc, &t.body, None, true);
            if !bc.terminated {
                bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::Unit),
                    span,
                });
            }
            if let Some(limit) = hir.def(t.def_id).and_then(|d| d.attrs.max_steps).filter(|&n| n != 0) {
                self.module.test_step_limits.insert(name.clone(), limit);
            }
            if let Some(expected) = &t.releases {
                self.module.release_tests.insert(name.clone(), expected.clone());
            }
            if let Some(fixture) = &t.replay {
                self.module.provider_tests.insert(name, fixture.clone());
            } else if !forall_params.is_empty() {
                self.module.forall_tests.insert(name, forall_params);
            }
            let fid = self.module.add_function(bc.func);
            self.module.test_roots.insert(fid);
            self.module.entry_points.push(fid);
        }
    }

    pub(crate) fn lower_fn_body(&mut self, hfn: &HirFn, fid: FuncId, body: &HirBlock) {
        let prev_in_std = std::mem::replace(&mut self.in_std_fn, hfn.from_std);
        self.comptime_fuel_used = 0;
        let mut func = self.module.functions[fid.index()].clone();
        func.step_budget = hfn.attrs.max_steps;
        func.is_real_time = hfn.attrs.is_real_time;
        func.is_may_park = hfn.attrs.is_may_park;
        func.is_worker_blocking = hfn.attrs.is_worker_blocking;
        if let Some(lanes) = hfn.attrs.lanes {
            let mut elem_bits = Vec::new();
            let hir_ty_bits = |ty: &slime_hir::HirType| match &ty.kind {
                slime_hir::HirTypeKind::Named {
                    res: slime_hir::Resolution::Builtin(sym),
                    ..
                } => match sym {
                    slime_hir::BuiltinSym::I8 | slime_hir::BuiltinSym::U8 => Some(8),
                    slime_hir::BuiltinSym::I16 | slime_hir::BuiltinSym::U16 => Some(16),
                    slime_hir::BuiltinSym::I32
                    | slime_hir::BuiltinSym::U32
                    | slime_hir::BuiltinSym::F32 => Some(32),
                    slime_hir::BuiltinSym::I64
                    | slime_hir::BuiltinSym::U64
                    | slime_hir::BuiltinSym::F64 => Some(64),
                    _ => None,
                },
                _ => None,
            };
            for p in &hfn.params {
                if let Some(bits) = p.ty.as_ref().and_then(hir_ty_bits) {
                    if !elem_bits.contains(&bits) {
                        elem_bits.push(bits);
                    }
                }
            }
            if let Some(bits) = hfn.ret.as_ref().and_then(hir_ty_bits) {
                if !elem_bits.contains(&bits) {
                    elem_bits.push(bits);
                }
            }
            if elem_bits.is_empty() {
                for local in func.locals.iter().take(func.param_count) {
                    if let Some(bits) = slime_mir::lane_scalar_type_bits(&local.ty).filter(|&b| b >= 8) {
                        if !elem_bits.contains(&bits) {
                            elem_bits.push(bits);
                        }
                    }
                }
                if let Some(bits) = slime_mir::lane_scalar_type_bits(&func.ret_ty).filter(|&b| b >= 8) {
                    if !elem_bits.contains(&bits) {
                        elem_bits.push(bits);
                    }
                }
            }
            self.module.lanes_metadata.insert(
                fid,
                slime_mir::LanesMetadata {
                    width_bits: lanes.width_bits,
                    lanes: lanes.lanes,
                    elem_bits,
                },
            );
        }
        fixed_clock::reserve_callback_slot(&self.module, &mut func);
        let entry = func.add_block();
        func.entry_block = entry;

        let mut bc = BodyCtx {
            func,
            cur_block: entry,
            float_scratch: None,
            locals: HashMap::new(),
            selectors: HashMap::new(),
            callbacks: HashMap::new(),
            template_aliases: HashMap::new(),
            row_overrides: HashMap::new(),
            columns_view_origins: HashMap::new(),
            is_ref_param: HashMap::new(),
            loop_stack: Vec::new(),
            terminated: false,
            task_worker: false,
            active_task_scope: None,
            fixed_clock: None,
            temp_counter: 0,
            owned_scopes: vec![Vec::new()],
            scope_drop_locals: Vec::new(),
            moved_owned: std::collections::HashSet::new(),
            secret_hir_locals: std::collections::HashSet::new(),
            conc_locals: HashMap::new(),
            yield_stub: None,
            yield_defers: Vec::new(),
        };

        if let Some(ret_hir) = hfn.ret.as_ref() {
            if let Ty::Iter(elem_chk) = slime_check::resolve_hir_type(self.hir, ret_hir) {
                if super::iter::yield_gen::hir_block_contains_yield(body) {
                    if self.t10.generators.contains_key(&hfn.def_id) {
                        self.in_std_fn = prev_in_std;
                        return;
                    }
                    self.lower_generator_fn_body(hfn, fid, body, bc, &elem_chk);
                    self.in_std_fn = prev_in_std;
                    return;
                }
            }
        }

        for (i, p) in hfn.params.iter().enumerate() {
            let ml = LocalId(i as u32);
            bc.locals.insert(p.local, ml);
            if matches!(bc.func.locals[i].ty, Type::Ref { .. }) {
                bc.is_ref_param.insert(ml, true);
            } else {
                if p.mode == ParamMode::Take {
                    t10::track_owned_local(&self.module, &mut bc, ml);
                }
                if let Some(pty) = p.ty.as_ref() {
                    let chk_ty = slime_check::resolve_hir_type(self.hir, pty);
                    self.mark_secret_local(&mut bc, ml, &chk_ty);
                }
            }
        }

        let ret_ty = bc.func.ret_ty.clone();
        let tail_op = self.lower_block_with_root(
            &mut bc,
            body,
            (ret_ty != Type::Unit).then_some(&ret_ty),
            true,
        );
        if !bc.terminated {
            if let Some(Operand::Move(p) | Operand::Copy(p)) = tail_op.as_ref() {
                if p.is_plain_local() {
                    t10::mark_moved_local(&mut bc, p.local);
                }
            }
            let exit_span = Self::mir_span(body.span);
            self.emit_all_owned_drops(&mut bc, exit_span);
            let tail_op = self.emit_secret_exit_zeroes(&mut bc, tail_op, false, exit_span);
            let val = if let Some(op) = tail_op {
                if ret_ty == Type::Unit {
                    Operand::Const(ConstValue::Unit)
                } else {
                    op
                }
            } else {
                default_const_for_type(&ret_ty)
            };
            bc.func.block_mut(bc.cur_block).set_term(Terminator::Return {
                value: val,
                span: exit_span,
            });
        }

        self.module.functions[fid.index()] = bc.func;
        self.in_std_fn = prev_in_std;
    }

    pub(crate) fn lower_block(&mut self, bc: &mut BodyCtx, block: &HirBlock) -> Option<Operand> {
        self.lower_block_coerced(bc, block, None)
    }

    pub(crate) fn lower_block_coerced(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        expected_ty: Option<&Type>,
    ) -> Option<Operand> {
        self.lower_block_with_root(bc, block, expected_ty, false)
    }

    pub(crate) fn lower_block_with_root(
        &mut self,
        bc: &mut BodyCtx,
        block: &HirBlock,
        expected_ty: Option<&Type>,
        is_fn_root: bool,
    ) -> Option<Operand> {
        let block_span = Self::mir_span(block.span);
        bc.func.lexical_scopes.push(block_span);
        bc.owned_scopes.push(Vec::new());
        bc.scope_drop_locals.push((bc.loop_stack.len(), Vec::new()));
        self.cleanup_push_scope(bc);
        for stmt in &block.stmts {
            if bc.terminated {
                break;
            }
            self.lower_scoped_stmt(bc, stmt);
        }
        if bc.terminated {
            let _ = self.cleanup_pop_scope(bc);
            bc.owned_scopes.pop();
            bc.scope_drop_locals.pop();
            return None;
        }
        let tail = block.tail.as_ref().map(|t| {
            let op = match expected_ty {
                Some(target) => self.lower_expr_coerced(bc, t, target, Self::mir_span(t.span)),
                None => self.lower_expr(bc, t),
            };
            t10::mark_moved_expr(bc, t);
            op
        });
        let cleanups = self.cleanup_pop_scope(bc);
        let tail_is_result_or_opt = block.tail.as_ref().is_some_and(|t| {
            matches!(
                self.check.expr_types.get(&t.id),
                Some(Ty::Result(..) | Ty::Option(_))
            )
        });
        let tail = if !bc.terminated && !cleanups.is_empty() {
            if is_fn_root || (tail_is_result_or_opt && cleanups.iter().any(|e| e.is_err)) {
                self.emit_exit_cleanups_for_value(bc, tail, cleanups, block_span)
            } else {
                let defers: Vec<_> = cleanups
                    .into_iter()
                    .rev()
                    .filter(|e| !e.is_err)
                    .map(|e| e.body)
                    .collect();
                if defers.is_empty() {
                    tail
                } else {
                    let saved = tail.map(|op| self.materialize_cleanup_value(bc, op, block_span));
                    self.emit_cleanup_exprs(bc, &defers);
                    saved
                }
            }
        } else {
            tail
        };
        if !bc.terminated {
            self.emit_pop_owned_scope(bc, block_span);
            let drops = bc.scope_drop_locals.pop().map(|(_, v)| v).unwrap_or_default();
            if drops.is_empty() {
                tail
            } else {
                let tail = tail.map(|op| match &op {
                    Operand::Copy(p) | Operand::Move(p) if drops.contains(&p.local) => {
                        self.materialize_cleanup_value(bc, op, block_span)
                    }
                    _ => op,
                });
                for ml in drops.into_iter().rev() {
                    bc.emit(Statement::StorageDead {
                        local: ml,
                        span: block_span,
                    });
                }
                tail
            }
        } else {
            bc.owned_scopes.pop();
            bc.scope_drop_locals.pop();
            tail
        }
    }
}
