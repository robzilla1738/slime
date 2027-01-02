use super::*;
use slime_mir::NarrowShape;

impl<'a> MirLowerCtx<'a> {
    pub(crate) fn ensure_table_stats(&mut self) -> StructId {
        if let Some(def) = self.module.structs.iter().find(|s| s.name == "__SlimeTableStats") {
            return def.id;
        }
        let word = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
        let span = MirSpan::synthetic();
        let fields = Ty::TABLE_STATS_FIELDS
            .into_iter()
            .map(|name| FieldDef { name: name.to_owned(), ty: word.clone(), span, default_value: None })
            .collect();
        self.module.add_struct(StructDef {
            id: StructId(0), name: "__SlimeTableStats".to_owned(), fields, is_copy: true, is_world: false, span,
        })
    }

    pub(crate) fn new(name: &str, hir: &'a HirModule, check: &'a CheckResult) -> Self {
        let mut module = Module::new(name);
        module.contains_secrets = hir.has_secrets;
        let target_ctx = hir.target_context.clone().unwrap_or_else(|| {
            slime_syntax::targets::TargetContext::for_pointer_width(matches!(
                check.pointer_width,
                PointerWidth::W32
            ))
        });
        let mut cond_redirects = HashMap::new();
        for (&canonical, members) in &hir.cond_groups {
            if let Some(&active) = members.iter().find(|&&mid| {
                let Some(def) = hir.def(mid) else {
                    return false;
                };
                let ctx = hir
                    .target_context_for_file(def.span.file)
                    .unwrap_or(&target_ctx);
                match def.attrs.when_cond.as_ref() {
                    Some(c) => c.eval(ctx),
                    None => true,
                }
            }) {
                cond_redirects.insert(canonical, active);
                for &m in members {
                    cond_redirects.insert(m, active);
                }
            }
        }
        for b in &hir.attrs.budgets {
            match b.metric.as_str() {
                "binary_kb" => module.budget_binary_kb = Some(b.limit.round() as u32),
                "frame_ms" => module.budget_frame_ms = Some(b.limit as f32),
                _ => {}
            }
        }
        Self {
            hir,
            check,
            module,
            struct_map: HashMap::new(),
            struct_instances: HashMap::new(),
            struct_fields: HashMap::new(),
            enum_map: HashMap::new(),
            enum_instances: HashMap::new(),
            enum_variant_fields: HashMap::new(),
            option_enums: HashMap::new(),
            chan_enums: HashMap::new(),
            result_enums: HashMap::new(),
            table_types: HashMap::new(),
            buffer_types: HashMap::new(),
            span_structs: HashMap::new(),
            owned_structs: HashMap::new(),
            func_map: HashMap::new(),
            external_func_map: None,
            specializations: HashMap::new(),
            specialization_time: std::time::Duration::ZERO,
            dynamic_clock: false,
            type_args: Vec::new(),
            active_defaults: Vec::new(),
            diagnostics: Vec::new(),
            synth_counter: 0,
            profile: BuildProfile::Dev,
            comptime_bindings: HashMap::new(),
            comptime_fuel_used: 0,
            comptime_depth: 0,
            comptime_trace: Vec::new(),
            t10: t10::T10State::default(),
            t12: conc::T12State::default(),
            math_stubs: HashMap::new(),
            comparison_helpers: HashMap::new(),
            grad_stubs: HashMap::new(),
            pending_grads: Vec::new(),
            extern_call_stubs: HashMap::new(),
            embed_root: None,
            embed_sites: HashMap::new(),
            in_std_fn: false,
            target_ctx,
            cond_redirects,
        }
    }

    #[inline]
    pub(crate) fn target_ctx_for_file(
        &self,
        file: slime_diagnostics::FileId,
    ) -> &slime_syntax::targets::TargetContext {
        self.hir
            .file_target_contexts
            .get(&file)
            .unwrap_or(&self.target_ctx)
    }

    #[inline]
    pub(crate) fn is_def_active(&self, did: DefId) -> bool {
        let Some(def) = self.hir.def(did) else {
            return false;
        };
        let ctx = self.target_ctx_for_file(def.span.file);
        match def.attrs.when_cond.as_ref() {
            Some(c) => c.eval(ctx),
            None => true,
        }
    }

    #[inline]
    pub(crate) fn resolve_active_def(&self, did: DefId) -> DefId {
        self.cond_redirects.get(&did).copied().unwrap_or(did)
    }

    pub(crate) fn mir_span(s: SrcSpan) -> MirSpan {
        MirSpan::new(s.file.0, s.start, s.end)
    }

    pub(crate) fn register_types(&mut self) {
        let mut struct_ids: Vec<DefId> = self.hir.structs.keys().copied().collect();
        struct_ids.retain(|did| self.hir.structs[did].generics.is_empty() && self.is_def_active(*did));
        struct_ids.sort();
        for did in &struct_ids {
            let s = &self.hir.structs[did];
            let sid = self.module.add_struct(StructDef {
                id: StructId(0),
                name: s.name.clone(),
                fields: Vec::new(),
                is_copy: s.attrs.is_copy || s.attrs.is_params,
                is_world: s.attrs.is_world,
                span: Self::mir_span(s.span),
            });
            self.struct_map.insert(*did, sid);
            if s.attrs.is_linear {
                self.module.linear_structs.insert(sid);
            }
            if s.is_view {
                self.module.view_structs.insert(sid);
            }
            if s.attrs.is_world && self.module.world_type.is_none() {
                self.module.world_type = Some(sid);
            }
        }

        let mut enum_ids: Vec<DefId> = self.hir.enums.keys().copied().collect();
        enum_ids.retain(|did| self.hir.enums[did].generics.is_empty() && self.is_def_active(*did));
        enum_ids.sort();
        for did in &enum_ids {
            let e = &self.hir.enums[did];
            let eid = self.module.add_enum(EnumDef {
                id: EnumId(0),
                name: e.name.clone(),
                variants: Vec::new(),
                is_copy: e.attrs.is_copy,
                span: Self::mir_span(e.span),
            });
            self.enum_map.insert(*did, eid);
            if e.attrs.is_linear {
                self.module.linear_enums.insert(eid);
            }
        }

        // Fill struct fields now that all StructId/EnumId slots exist.
        for did in &struct_ids {
            let s = self.hir.structs[did].clone();
            let sid = self.struct_map[did];
            let mut fields = Vec::new();
            let mut fmap = HashMap::new();
            for (idx, f) in s.fields.iter().enumerate() {
                let fty = self.lower_hir_type(&f.ty);
                if let Some(shape) = self.storage_shape(&f.ty) {
                    insert_field_shape(&mut self.module, sid, idx, shape);
                }
                fmap.insert(f.name.clone(), idx);
                fields.push(FieldDef {
                    name: f.name.clone(),
                    ty: fty,
                    span: Self::mir_span(f.span),
                    default_value: f.default.as_ref().and_then(|e| self.eval_const_value(e)),
                });
            }
            self.struct_fields.insert(sid, fmap);
            self.module.structs[sid.index()].fields = fields;
        }

        for did in enum_ids {
            self.fill_enum(did, self.enum_map[&did], &[]);
        }
    }

    pub(crate) fn drop_impl_target_def(
        hir: &HirModule,
        imp: &slime_hir::HirImpl,
    ) -> Option<DefId> {
        let (did, args) = match &imp.target.kind {
            HirTypeKind::Named {
                res: Resolution::Def(did),
                args,
                ..
            } => (*did, args),
            _ => return None,
        };
        let expected = hir
            .structs
            .get(&did)
            .map(|s| s.generics.len())
            .or_else(|| hir.enums.get(&did).map(|e| e.generics.len()))
            .unwrap_or(0);
        if args.len() != expected {
            return None;
        }
        let mut seen = BTreeSet::new();
        for a in args {
            match &a.kind {
                HirTypeKind::Named {
                    res: Resolution::TypeParam(idx, _),
                    args: inner,
                    ..
                } if inner.is_empty() && seen.insert(*idx) => {}
                _ => return None,
            }
        }
        Some(did)
    }

    pub(crate) fn register_drop_impls(&mut self) {
        for imp in &self.hir.impls {
            if imp
                .when_cond
                .as_ref()
                .is_some_and(|c| !c.eval(self.target_ctx_for_file(imp.span.file)))
            {
                continue;
            }
            let Some(tid) = imp.trait_id else { continue };
            let Some(tr) = self.hir.traits.get(&tid) else { continue };
            if !slime_syntax::cleanup::is_drop_trait_name(&tr.name) {
                continue;
            }
            let Some(target_did) = Self::drop_impl_target_def(self.hir, imp) else {
                continue;
            };
            let Some(&drop_did) = imp.methods.iter().find(|&&mid| {
                self.is_def_active(mid)
                    && self.hir.fns.get(&mid).is_some_and(|f| f.name == "drop")
            }) else {
                continue;
            };
            let Some(fid) = self.lookup_func(&drop_did) else {
                continue;
            };
            if let Some(&sid) = self.struct_map.get(&target_did) {
                self.module.user_drops.struct_drops.insert(sid, fid);
            } else if let Some(&eid) = self.enum_map.get(&target_did) {
                self.module.user_drops.enum_drops.insert(eid, fid);
            }
        }
    }

    pub(crate) fn enum_for_expr(&mut self, id: HirId) -> Option<EnumId> {
        let Ty::Named(did, args) = self.check.expr_types.get(&id)? else { return None };
        self.enum_instance(*did, args)
    }

    pub(crate) fn ensure_chan_enum(&mut self, kind: u8, inner: Type) -> EnumId {
        let key = (kind, inner.clone());
        if let Some(&id) = self.chan_enums.get(&key) {
            return id;
        }
        let inner_copy = self.module.is_type_copy(&inner);
        let (name, variants, is_copy) = match kind {
            0 => (
                format!("RecvState_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Item".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                    VariantDef { name: "Empty".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            1 => (
                format!("SendOwnedResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Ok".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Full".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            2 => (
                format!("RecvWaitResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Item".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "TimedOut".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Cancelled".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            3 => (
                format!("SendWaitResult_{}", short_ty_name(&inner)),
                vec![
                    VariantDef { name: "Ok".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    VariantDef { name: "Closed".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "TimedOut".to_owned(), payload: vec![inner.clone()], span: MirSpan::synthetic() },
                    VariantDef { name: "Cancelled".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                ],
                inner_copy,
            ),
            _ => {
                let usize_ty = self.lower_checked_ty(&Ty::Int(IntTy::Usize));
                let (ready_etid, _) = self.buffer_for_elem(usize_ty);
                (
                    format!("WaitEvent_{}", short_ty_name(&inner)),
                    vec![
                        VariantDef { name: "Visitor".to_owned(), payload: vec![Type::U64], span: MirSpan::synthetic() },
                        VariantDef { name: "Ready".to_owned(), payload: vec![Type::Table(ready_etid)], span: MirSpan::synthetic() },
                        VariantDef { name: "Message".to_owned(), payload: vec![inner], span: MirSpan::synthetic() },
                        VariantDef { name: "TimeUp".to_owned(), payload: Vec::new(), span: MirSpan::synthetic() },
                    ],
                    false,
                )
            }
        };
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name,
            variants,
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.chan_enums.insert(key, id);
        id
    }

    pub(crate) fn ensure_option_enum(&mut self, inner: Type) -> EnumId {
        if let Some(&id) = self.option_enums.get(&inner) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&inner);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Option_{}", short_ty_name(&inner)),
            variants: vec![
                VariantDef {
                    name: "None".to_owned(),
                    payload: Vec::new(),
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Some".to_owned(),
                    payload: vec![inner.clone()],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.option_enums.insert(inner, id);
        id
    }

    pub(crate) fn ensure_result_enum(&mut self, ok: Type, err: Type) -> EnumId {
        let key = (ok.clone(), err.clone());
        if let Some(&id) = self.result_enums.get(&key) {
            return id;
        }
        let is_copy = self.module.is_type_copy(&ok) && self.module.is_type_copy(&err);
        let id = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("Result_{}_{}", short_ty_name(&ok), short_ty_name(&err)),
            variants: vec![
                VariantDef {
                    name: "Ok".to_owned(),
                    payload: vec![ok],
                    span: MirSpan::synthetic(),
                },
                VariantDef {
                    name: "Err".to_owned(),
                    payload: vec![err],
                    span: MirSpan::synthetic(),
                },
            ],
            is_copy,
            span: MirSpan::synthetic(),
        });
        self.result_enums.insert(key, id);
        id
    }

    pub(crate) fn column_field_indices(&self, elem: &Type, names: &[String]) -> Vec<u32> {
        let cols = self.module.soa_columns_for(elem);
        names
            .iter()
            .filter_map(|name| cols.iter().position(|(n, _)| n == name).map(|i| i as u32))
            .collect()
    }

    pub(crate) fn column_field_ty(&self, elem_type: ElemTypeId, field_idx: u32) -> Type {
        let elem = &self.module.table_types[elem_type.index()].elem_ty;
        self.module
            .soa_columns_for(elem)
            .get(field_idx as usize)
            .map(|(_, ty)| ty.clone())
            .unwrap_or(Type::Unit)
    }

    pub(crate) fn columns_elem_ty(&self, func: &Function, columns: &Place) -> Type {
        match self.place_ty(func, columns) {
            Type::Columns(etid) => self.module.table_types[etid.index()].elem_ty.clone(),
            _ => Type::Unit,
        }
    }

    pub(crate) fn coerce_u32_index(&self, bc: &mut BodyCtx, raw: Operand, span: MirSpan) -> Operand {
        match self.operand_ty(&bc.func, &raw) {
            Type::I32 => emit_cast(bc, CastKind::I32ToU32Checked, raw, Type::U32, span),
            Type::U64 => emit_cast(bc, CastKind::U64ToU32Checked, raw, Type::U32, span),
            _ => raw,
        }
    }

    pub(crate) fn lower_columns_project(
        &mut self,
        bc: &mut BodyCtx,
        base: &HirExpr,
        args: &[HirCallArg],
        mutable: bool,
        span: MirSpan,
    ) -> Operand {
        let mut root_expr = base;
        let mut allowed_chain: Option<Vec<String>> = None;
        while let HirExprKind::MethodCall { base: inner, method, args: inner_args, .. } = &root_expr.kind {
            if method != "project" {
                break;
            }
            let inner_names: Vec<String> = inner_args
                .iter()
                .filter_map(|a| match &a.value.kind {
                    HirExprKind::Path { segments, .. } if segments.len() == 1 => {
                        Some(segments[0].clone())
                    }
                    _ => None,
                })
                .collect();
            allowed_chain = Some(match allowed_chain {
                Some(cur) => cur.into_iter().filter(|n| inner_names.contains(n)).collect(),
                None => inner_names,
            });
            root_expr = inner;
        }
        let Some(mut place) = self.place_for_access(bc, root_expr, mutable) else {
            return Operand::Const(ConstValue::Unit);
        };
        let (etid, allowed_fields) = match self.place_ty(&bc.func, &place) {
            Type::Columns(etid) => (etid, None),
            Type::ColumnsView { mutable: view_mut, elem_type, fields } => {
                if mutable && !view_mut {
                    return self.unsupported_value(span, "cannot mutably project an immutable columns view");
                }
                let Some(Some(origin)) = bc.columns_view_origins.get(&place.local).cloned() else {
                    return self.unsupported_value(span, "cannot re-project a columns view without a unique backing columns local");
                };
                place = origin;
                (elem_type, Some(fields))
            }
            _ => return Operand::Const(ConstValue::Unit),
        };
        let elem = self.module.table_types[etid.index()].elem_ty.clone();
        let names: Vec<String> = args
            .iter()
            .filter_map(|a| match &a.value.kind {
                HirExprKind::Path { segments, .. } if segments.len() == 1 => {
                    Some(segments[0].clone())
                }
                _ => None,
            })
            .collect();
        if let Some(ref outer_names) = allowed_chain {
            if names.iter().any(|n| !outer_names.contains(n)) {
                return self.unsupported_value(span, "projected column is excluded by outer projection");
            }
        }
        let fields = self.column_field_indices(&elem, &names);
        if let Some(ref outer_fields) = allowed_fields {
            if fields.iter().any(|fi| !outer_fields.contains(fi)) {
                return self.unsupported_value(span, "projected column is excluded by outer projection");
            }
        }
        let view_ty = Type::ColumnsView {
            mutable,
            elem_type: etid,
            fields: fields.clone(),
        };
        let tmp = bc.new_temp(view_ty, span);
        bc.emit(Statement::Assign {
            place: Place::local(tmp),
            rvalue: Rvalue::ColumnsProject {
                columns: place,
                fields,
                mutable,
            },
            span,
        });
        if mutable {
            Operand::Move(Place::local(tmp))
        } else {
            Operand::Copy(Place::local(tmp))
        }
    }

    pub(crate) fn ensure_table_type(&mut self, elem: Type) -> (ElemTypeId, slime_mir::TableId) {
        if let Some(&pair) = self.table_types.get(&elem) {
            return pair;
        }
        let name = short_ty_name(&elem);
        let etid = self.module.add_table_type(name.clone(), elem.clone());
        let tid = self.module.add_table(name, etid);
        self.table_types.insert(elem, (etid, tid));
        (etid, tid)
    }

    pub(crate) fn view_shape(&self, ty: &HirType) -> Option<NarrowShape> {
        match &ty.kind {
            HirTypeKind::Slice(elem) | HirTypeKind::Array { elem, .. } => {
                if let Some(bits) = self.array_scalar_bits(elem) {
                    Some(NarrowShape::Bits(bits))
                } else {
                    self.tuple_array_shape(elem)
                        .map(|inner| NarrowShape::Array(Box::new(inner)))
                }
            }
            HirTypeKind::Tuple(_) => self.tuple_array_shape(ty),
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::Str), .. } => {
                Some(NarrowShape::Bits(8))
            }
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::View | BuiltinSym::MutView), args, .. } => {
                self.view_shape(args.first()?)
            }
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.view_shape(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => None,
        }
    }

    pub(crate) fn array_scalar_bits(&self, ty: &HirType) -> Option<u32> {
        match &ty.kind {
            HirTypeKind::Array { elem, .. } => self.array_scalar_bits(elem),
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.array_scalar_bits(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => self.lower_scalar_bits(ty),
        }
    }

    pub(crate) fn storage_shape(&self, ty: &HirType) -> Option<NarrowShape> {
        match &ty.kind {
            HirTypeKind::Array { elem, .. } => {
                if let Some(bits) = self.array_scalar_bits(elem) {
                    Some(NarrowShape::Bits(bits))
                } else {
                    self.tuple_array_shape(elem)
                        .map(|inner| NarrowShape::Array(Box::new(inner)))
                }
            }
            HirTypeKind::Tuple(_) => self.tuple_array_shape(ty),
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.storage_shape(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => self.lower_scalar_bits(ty).map(NarrowShape::Bits),
        }
    }

    /// Tuple fields only record narrow shapes for nested narrow arrays (keeping
    /// scalar `u8`/`u16` tuple elements wide so C tuple ABI stays unchanged).
    fn tuple_array_shape(&self, ty: &HirType) -> Option<NarrowShape> {
        match &ty.kind {
            HirTypeKind::Array { elem, .. } => {
                if let Some(bits) = self.array_scalar_bits(elem) {
                    Some(NarrowShape::Bits(bits))
                } else {
                    self.tuple_array_shape(elem)
                        .map(|inner| NarrowShape::Array(Box::new(inner)))
                }
            }
            HirTypeKind::Tuple(elems) => {
                let parts: Vec<Option<NarrowShape>> =
                    elems.iter().map(|e| self.tuple_array_shape(e)).collect();
                parts.iter().any(Option::is_some).then_some(NarrowShape::Tuple(parts))
            }
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.tuple_array_shape(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => None,
        }
    }

    pub(crate) fn lower_scalar_bits(&self, ty: &HirType) -> Option<u32> {
        match &ty.kind {
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::U8 | BuiltinSym::I8), .. } => Some(8),
            HirTypeKind::Named { res: Resolution::Builtin(BuiltinSym::U16 | BuiltinSym::I16), .. } => Some(16),
            HirTypeKind::Named { res: Resolution::Def(id), .. } => {
                self.lower_scalar_bits(self.hir.type_aliases.get(id)?.target.as_ref()?)
            }
            _ => None,
        }
    }
}

pub(crate) fn insert_field_shape(
    module: &mut Module,
    sid: StructId,
    idx: usize,
    shape: NarrowShape,
) {
    match shape {
        NarrowShape::Bits(bits) => {
            module.narrow_fields.insert((sid, idx), bits);
        }
        other => {
            module.narrow_field_shapes.insert((sid, idx), other);
        }
    }
}

pub(crate) fn insert_local_shape(func: &mut Function, local: LocalId, shape: NarrowShape) {
    match shape {
        NarrowShape::Bits(bits) => {
            func.narrow_views.insert(local, bits);
        }
        other => {
            func.narrow_local_shapes.insert(local, other);
        }
    }
}

pub(crate) fn ty_array_scalar_bits(ty: &Ty) -> Option<u32> {
    match ty {
        Ty::Array(elem, _) => ty_array_scalar_bits(elem),
        other => narrow_width(Some(other)),
    }
}

fn ty_tuple_array_shape(ty: &Ty) -> Option<NarrowShape> {
    match ty {
        Ty::Array(elem, _) => {
            if let Some(bits) = ty_array_scalar_bits(elem) {
                Some(NarrowShape::Bits(bits))
            } else {
                ty_tuple_array_shape(elem).map(|inner| NarrowShape::Array(Box::new(inner)))
            }
        }
        Ty::Tuple(elems) => {
            let parts: Vec<Option<NarrowShape>> = elems.iter().map(ty_tuple_array_shape).collect();
            parts.iter().any(Option::is_some).then_some(NarrowShape::Tuple(parts))
        }
        _ => None,
    }
}

pub(crate) fn ty_storage_shape(ty: &Ty) -> Option<NarrowShape> {
    match ty {
        Ty::Array(elem, _) => {
            if let Some(bits) = ty_array_scalar_bits(elem) {
                Some(NarrowShape::Bits(bits))
            } else {
                ty_tuple_array_shape(elem).map(|inner| NarrowShape::Array(Box::new(inner)))
            }
        }
        Ty::Tuple(_) => ty_tuple_array_shape(ty),
        other => narrow_width(Some(other)).map(NarrowShape::Bits),
    }
}

pub(crate) fn ty_view_shape(ty: &Ty) -> Option<NarrowShape> {
    match ty {
        Ty::View(inner) | Ty::MutView(inner) => ty_view_shape(inner),
        Ty::Slice(elem) | Ty::Array(elem, _) => {
            if let Some(bits) = ty_array_scalar_bits(elem) {
                Some(NarrowShape::Bits(bits))
            } else {
                ty_tuple_array_shape(elem).map(|inner| NarrowShape::Array(Box::new(inner)))
            }
        }
        Ty::Tuple(_) => ty_tuple_array_shape(ty),
        Ty::Str => Some(NarrowShape::Bits(8)),
        _ => None,
    }
}

impl<'a> MirLowerCtx<'a> {

    pub(crate) fn lower_hir_type(&mut self, hty: &HirType) -> Type {
        match &hty.kind {
            HirTypeKind::Named { res, args, .. } => match res {
                Resolution::Builtin(b) => match b {
                    BuiltinSym::Bool => Type::Bool,
                    BuiltinSym::Char => Type::U32,
                    BuiltinSym::Str => text_type(),
                    BuiltinSym::Isize if self.check.pointer_width == PointerWidth::W64 => Type::I64,
                    BuiltinSym::Usize if self.check.pointer_width == PointerWidth::W64 => Type::U64,
                    BuiltinSym::I8 | BuiltinSym::I16 | BuiltinSym::I32 | BuiltinSym::Isize => Type::I32,
                    BuiltinSym::I64 => Type::I64,
                    BuiltinSym::I128 | BuiltinSym::U128 => Type::Struct(self.ensure_wide128_struct()),
                    BuiltinSym::U8 | BuiltinSym::U16 | BuiltinSym::U32 | BuiltinSym::Usize => Type::U32,
                    BuiltinSym::U64 => Type::U64,
                    BuiltinSym::Decimal => Type::Struct(self.ensure_decimal_struct()),
                    BuiltinSym::BigInt => Type::Struct(self.ensure_bigint_struct()),
                    BuiltinSym::F16 | BuiltinSym::Bf16 => Type::U32,
                    BuiltinSym::F32 => Type::F32,
                    BuiltinSym::F64 => Type::F64,
                    BuiltinSym::Vec2f | BuiltinSym::Vec2i | BuiltinSym::Vec2u
                    | BuiltinSym::Vec3f | BuiltinSym::Vec3i | BuiltinSym::Vec3u
                    | BuiltinSym::Vec4f | BuiltinSym::Vec4i | BuiltinSym::Vec4u => {
                        self.lower_checked_ty(&Ty::from_builtin(*b, vec![]).expect("vector type"))
                    }
                    BuiltinSym::Mat2 => matrices::column_type(2),
                    BuiltinSym::Mat3 => matrices::column_type(3),
                    BuiltinSym::Mat4 => Type::Mat4,
                    BuiltinSym::Range => {
                        let elem = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        ranges::range_type(elem)
                    }
                    BuiltinSym::Option => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_option_enum(inner))
                    }
                    BuiltinSym::Result => {
                        let ok = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let err = args
                            .get(1)
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::I32);
                        Type::Enum(self.ensure_result_enum(ok, err))
                    }
                    BuiltinSym::Map
                    | BuiltinSym::Set
                    | BuiltinSym::String
                    | BuiltinSym::Vec
                    | BuiltinSym::StrSpan
                    | BuiltinSym::ByteSpan
                    | BuiltinSym::StrSpan64
                    | BuiltinSym::Owned => {
                        self.lower_checked_ty(&slime_check::resolve_hir_type(self.hir, hty))
                    }
                    BuiltinSym::Shared
                    | BuiltinSym::Weak
                    | BuiltinSym::Box
                    | BuiltinSym::DynTrait
                    | BuiltinSym::ClosureFn
                    | BuiltinSym::ClosureFnMut
                    | BuiltinSym::ClosureFnOnce
                    | BuiltinSym::Ptr
                    | BuiltinSym::MutPtr
                    | BuiltinSym::Secret
                    | BuiltinSym::Wrapping
                    | BuiltinSym::Saturating
                    | BuiltinSym::Stored
                    | BuiltinSym::Chan
                    | BuiltinSym::Lock
                    | BuiltinSym::OnceLock
                    | BuiltinSym::AtomicU64
                    | BuiltinSym::AtomicBool => {
                        let resolved = slime_check::resolve_hir_type(self.hir, hty);
                        let concrete = slime_check::ty::subst_ty(&resolved, &self.type_args);
                        self.lower_checked_ty(&concrete)
                    }
                    BuiltinSym::TableStats => Type::Struct(self.ensure_table_stats()),
                    BuiltinSym::Table => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (etid, _) = self.ensure_table_type(inner);
                        Type::Table(etid)
                    }
                    BuiltinSym::Columns => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (etid, _) = self.ensure_table_type(inner.clone());
                        if args.len() > 1 {
                            let names: Vec<String> = args[1..]
                                .iter()
                                .filter_map(|a| match &a.kind {
                                    HirTypeKind::Named { name, .. } => Some(name.clone()),
                                    _ => None,
                                })
                                .collect();
                            let fields = self.column_field_indices(&inner, &names);
                            Type::ColumnsView {
                                mutable: false,
                                elem_type: etid,
                                fields,
                            }
                        } else {
                            Type::Columns(etid)
                        }
                    }
                    BuiltinSym::Id => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let (_, tid) = self.ensure_table_type(inner);
                        Type::Handle(tid)
                    }
                    BuiltinSym::Tape | BuiltinSym::Run | BuiltinSym::Branch => Type::U64,
                    BuiltinSym::RecvState => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(0, inner))
                    }
                    BuiltinSym::SendOwnedResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(1, inner))
                    }
                    BuiltinSym::RecvWaitResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(2, inner))
                    }
                    BuiltinSym::SendWaitResult => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(3, inner))
                    }
                    BuiltinSym::WaitEvent => {
                        let inner = args.first().map(|t| self.lower_hir_type(t)).unwrap_or(Type::Unit);
                        Type::Enum(self.ensure_chan_enum(4, inner))
                    }
                    BuiltinSym::TapeError | BuiltinSym::FmtError | BuiltinSym::IoError | BuiltinSym::DbError => Type::U32,
                    BuiltinSym::File | BuiltinSym::TcpListener | BuiltinSym::TcpStream
                    | BuiltinSym::DbConn | BuiltinSym::DbStmt | BuiltinSym::DbTx | BuiltinSym::DbRows
                    | BuiltinSym::HttpReq | BuiltinSym::WsSession | BuiltinSym::WsFrame
                    | BuiltinSym::TlsServerCtx | BuiltinSym::TlsClientCtx | BuiltinSym::TlsStream
                    | BuiltinSym::DesktopWindow | BuiltinSym::PickedFile => Type::U64,
                    BuiltinSym::FsMeta => Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]),
                    BuiltinSym::SockAddr => Type::Tuple(vec![Type::U32, Type::U32]),
                    BuiltinSym::DiffWitness => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Tuple(vec![Type::U32, inner.clone(), inner])
                    }
                    BuiltinSym::View => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        Type::Ref { mutable: false, inner: Box::new(inner) }
                    }
                    BuiltinSym::MutView => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or(Type::Unit);
                        let inner = match inner {
                            Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                            other => other,
                        };
                        Type::Ref { mutable: true, inner: Box::new(inner) }
                    }
                    _ => Type::Unit,
                },
                Resolution::SelfType(Some(did)) => {
                    if let Some((tid, concrete)) = self
                        .t10
                        .trait_self_override
                        .as_ref()
                        .filter(|(tid, _)| *tid == *did)
                        .cloned()
                    {
                        let _ = tid;
                        return self.lower_checked_ty(&concrete);
                    }
                    if let Some(&sid) = self.struct_map.get(did) {
                        Type::Struct(sid)
                    } else if self.hir.structs.contains_key(did) || self.hir.enums.contains_key(did)
                        || self.hir.type_aliases.contains_key(did) && !args.is_empty() {
                        let resolved = slime_check::resolve_hir_type(self.hir, hty);
                        let concrete = slime_check::ty::subst_ty(&resolved, &self.type_args);
                        self.lower_checked_ty(&concrete)
                    } else if let Some(alias) = self.hir.type_aliases.get(did) {
                        if let Some(ref t) = alias.target {
                            self.lower_hir_type(t)
                        } else {
                            Type::Unit
                        }
                    } else {
                        Type::Unit
                    }
                }
                Resolution::Def(did) => {
                    if let Some(&sid) = self.struct_map.get(did) {
                        Type::Struct(sid)
                    } else if self.hir.structs.contains_key(did) || self.hir.enums.contains_key(did)
                        || self.hir.type_aliases.contains_key(did) && !args.is_empty() {
                        let resolved = slime_check::resolve_hir_type(self.hir, hty);
                        let concrete = slime_check::ty::subst_ty(&resolved, &self.type_args);
                        self.lower_checked_ty(&concrete)
                    } else if let Some(alias) = self.hir.type_aliases.get(did) {
                        if let Some(ref t) = alias.target {
                            self.lower_hir_type(t)
                        } else {
                            Type::Unit
                        }
                    } else {
                        Type::Unit
                    }
                }
                Resolution::TypeParam(index, _) => {
                    self.type_args.get(*index as usize).cloned()
                        .map(|ty| self.lower_checked_ty(&ty)).unwrap_or(Type::Unit)
                }
                _ => Type::Unit,
            },
            HirTypeKind::Tuple(ts) if ts.is_empty() => Type::Unit,
            HirTypeKind::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_hir_type(t)).collect()),
            HirTypeKind::Array { elem, len } => {
                let et = self.lower_hir_type(elem);
                let n = len
                    .or_else(|| {
                        if let Some((idx, _)) = self.hir.array_const_params.get(&hty.id) {
                            return match self.type_args.get(*idx as usize) {
                                Some(Ty::ConstVal(k)) => Some(*k),
                                _ => None,
                            };
                        }
                        let cexpr = self.hir.array_const_exprs.get(&hty.id)?;
                        match cexpr.eval(&|idx| match self.type_args.get(idx as usize) {
                            Some(Ty::ConstVal(k)) => Some(*k),
                            _ => None,
                        }) {
                            Ok(opt) => opt,
                            Err(reason) => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "invalid array length `{}`: {reason}",
                                        cexpr.display()
                                    ))
                                    .with_code("E0320")
                                    .with_primary(hty.span, reason),
                                );
                                None
                            }
                        }
                    })
                    .unwrap_or(0);
                Type::Array(Box::new(et), n as u32)
            }
            HirTypeKind::Slice(elem) => {
                let et = self.lower_hir_type(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            HirTypeKind::Fn { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(mode, t)| {
                        let inner = self.lower_hir_type(t);
                        t10::abi_param_ty(&self.module, *mode, inner)
                    })
                    .collect();
                let sig = slime_mir::FuncSig {
                    params: p_tys,
                    ret: self.lower_hir_type(ret),
                };
                Type::Func(self.module.intern_sig(sig))
            }
            _ => Type::Unit,
        }
    }

    pub(crate) fn lower_checked_ty(&mut self, ty: &Ty) -> Type {
        match ty {
            Ty::Unit | Ty::Never | Ty::Error => Type::Unit,
            Ty::TypeParam(index, _) => self.type_args.get(*index as usize).cloned()
                .filter(|ty| !matches!(ty, Ty::TypeParam(..)))
                .map(|ty| self.lower_checked_ty(&ty)).unwrap_or(Type::Unit),
            Ty::Bool => Type::Bool,
            Ty::Char => Type::U32,
            Ty::Str => text_type(),
            Ty::Int(IntTy::Isize) if self.check.pointer_width == PointerWidth::W64 => Type::I64,
            Ty::Int(IntTy::Usize) if self.check.pointer_width == PointerWidth::W64 => Type::U64,
            Ty::Int(IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::Isize) => Type::I32,
            Ty::Int(IntTy::I64) => Type::I64,
            Ty::Int(IntTy::I128 | IntTy::U128) => Type::Struct(self.ensure_wide128_struct()),
            Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::U32 | IntTy::Usize) => Type::U32,
            Ty::Int(IntTy::U64) => Type::U64,
            Ty::Wrapping(inner) | Ty::Saturating(inner) => self.lower_checked_ty(inner),
            Ty::Decimal => Type::Struct(self.ensure_decimal_struct()),
            Ty::BigInt => Type::Struct(self.ensure_bigint_struct()),
            Ty::Float(FloatTy::F16 | FloatTy::Bf16) => Type::U32,
            Ty::Float(FloatTy::F32) => Type::F32,
            Ty::Float(FloatTy::F64) => Type::F64,
            Ty::Vec(slime_check::VecElem::I32, n) => Type::Array(Box::new(Type::I32), u32::from(*n)),
            Ty::Vec(slime_check::VecElem::U32, n) => Type::Array(Box::new(Type::U32), u32::from(*n)),
            Ty::Vec(_, 2) => Type::Vec2,
            Ty::Vec(_, 3) => Type::Vec3,
            Ty::Vec(_, 4) => Type::Vec4,
            Ty::Mat(n @ (2 | 3)) => matrices::column_type(*n as usize),
            Ty::Mat(4) => Type::Mat4,
            Ty::Named(did, args) => {
                if let Some(&sid) = self.struct_map.get(did) {
                    Type::Struct(sid)
                } else if self.hir.structs.contains_key(did) {
                    self.specialize_struct(*did, args)
                } else if let Some(eid) = self.enum_instance(*did, args) {
                    Type::Enum(eid)
                } else {
                    Type::Unit
                }
            }
            Ty::Option(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_option_enum(inner))
            }
            Ty::RecvState(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(0, inner))
            }
            Ty::SendOwnedResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(1, inner))
            }
            Ty::RecvWaitResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(2, inner))
            }
            Ty::SendWaitResult(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(3, inner))
            }
            Ty::WaitEvent(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Enum(self.ensure_chan_enum(4, inner))
            }
            Ty::Result(ok, err) => {
                let ot = self.lower_checked_ty(ok);
                let et = self.lower_checked_ty(err);
                Type::Enum(self.ensure_result_enum(ot, et))
            }
            Ty::String => Type::Table(self.buffer_type(ty).0),
            Ty::VecList(_) => Type::Table(self.buffer_type(ty).0),
            Ty::Map(k, v) => {
                let text_key = collections::is_text_ty(k);
                let key_ty = if text_key {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                let val_ty = self.lower_checked_ty(v);
                let slots_ty = Type::Table(self.buffer_for_elem(collections::slot_type()).0);
                if text_key || !self.module.is_type_copy(&val_ty) || !self.module.is_type_copy(&key_ty) {
                    Type::Tuple(vec![
                        Type::Table(self.buffer_for_elem(val_ty).0),
                        slots_ty,
                        Type::Table(self.buffer_for_elem(key_ty).0),
                    ])
                } else {
                    let row = Type::Tuple(vec![key_ty, val_ty]);
                    Type::Tuple(vec![
                        Type::Table(self.buffer_for_elem(row).0),
                        slots_ty,
                    ])
                }
            }
            Ty::MapEntry(k, v) => {
                let map_ty = self.lower_checked_ty(&Ty::Map(k.clone(), v.clone()));
                let key_ty = if collections::is_text_ty(k) {
                    Type::Table(self.buffer_type(&Ty::String).0)
                } else {
                    self.lower_checked_ty(k)
                };
                Type::Tuple(vec![
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(map_ty),
                    },
                    Type::U32,
                    Type::U32,
                    key_ty,
                    Type::U32,
                ])
            }
            Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => Type::Struct(self.span_struct_id(ty)),
            Ty::Owned(inner) => Type::Struct(self.owned_struct_id(inner)),
            Ty::Shared(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Struct(self.ensure_shared_struct(it))
            }
            Ty::OnceLock(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Struct(self.ensure_once_lock_struct(it))
            }
            Ty::Weak(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Struct(self.ensure_weak_struct(it))
            }
            Ty::Box(inner) => {
                let it = self.lower_checked_ty(inner);
                Type::Table(self.buffer_for_elem(it).0)
            }
            Ty::DynTrait(tid) => Type::Struct(self.ensure_fat_struct(*tid, false)),
            Ty::BoxDyn(tid) => Type::Struct(self.ensure_fat_struct(*tid, true)),
            Ty::Closure { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(m, t)| {
                        let inner = self.lower_checked_ty(t);
                        t10::abi_param_ty(&self.module, *m, inner)
                    })
                    .collect();
                let r_ty = self.lower_checked_ty(ret);
                Type::Struct(self.ensure_closure_struct(p_tys, r_ty))
            }
            Ty::Iter(_) => Type::Unit,
            Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::BuiltinHandle(_) => Type::U64,
            Ty::Secret(inner) => {
                self.module.contains_secrets = true;
                self.lower_checked_ty(inner)
            }
            Ty::Set(_) => {
                let row = self.index_row(ty);
                let Type::Tuple(mut fields) = row else {
                    unreachable!("set row")
                };
                let key_ty = fields.remove(0);
                Type::Tuple(vec![
                    Type::Table(self.buffer_for_elem(key_ty).0),
                    Type::Table(self.buffer_for_elem(collections::slot_type()).0),
                ])
            }
            Ty::TableStats => Type::Struct(self.ensure_table_stats()),
            Ty::Table(t) => {
                let inner = self.lower_checked_ty(t);
                let (etid, _) = self.ensure_table_type(inner);
                Type::Table(etid)
            }
            Ty::Columns(t) => {
                let inner = self.lower_checked_ty(t);
                let (etid, _) = self.ensure_table_type(inner);
                Type::Columns(etid)
            }
            Ty::ColumnsView { elem, fields } => {
                let inner = self.lower_checked_ty(elem);
                let (etid, _) = self.ensure_table_type(inner.clone());
                let field_idxs = self.column_field_indices(&inner, fields);
                Type::ColumnsView {
                    mutable: false,
                    elem_type: etid,
                    fields: field_idxs,
                }
            }
            Ty::Id(t) => {
                let inner = self.lower_checked_ty(t);
                let (_, tid) = self.ensure_table_type(inner);
                Type::Handle(tid)
            }
            Ty::Tape(_) | Ty::Run(_, _) | Ty::Branch(_, _, _) => Type::U64,
            Ty::TapeError => Type::U32,
            Ty::FmtError | Ty::IoError | Ty::DbError => Type::U32,
            Ty::FsMeta => Type::Tuple(vec![Type::U64, Type::U64, Type::U64, Type::U64]),
            Ty::SockAddr => Type::Tuple(vec![Type::U32, Type::U32]),
            Ty::ComptimeField | Ty::ComptimeVariant | Ty::ComptimeProj => Type::Unit,
            Ty::DiffWitness(t) => {
                let inner = self.lower_checked_ty(t);
                Type::Tuple(vec![Type::U32, inner.clone(), inner])
            }
            Ty::Range(elem) => ranges::range_type(self.lower_checked_ty(elem)),
            Ty::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.lower_checked_ty(t)).collect()),
            Ty::Array(elem, Some(len)) => {
                let et = self.lower_checked_ty(elem);
                let n = match len {
                    slime_check::ConstLen::Value(k) => *k,
                    slime_check::ConstLen::Param(idx, _) => match self.type_args.get(*idx as usize) {
                        Some(Ty::ConstVal(k)) => *k,
                        _ => 0,
                    },
                    slime_check::ConstLen::Expr(expr) => match expr.eval(&|idx| match self.type_args.get(idx as usize) {
                        Some(Ty::ConstVal(k)) => Some(*k),
                        _ => None,
                    }) {
                        Ok(Some(k)) => k,
                        Ok(None) => 0,
                        Err(reason) => {
                            self.diagnostics.push(
                                Diagnostic::error(format!("invalid array length `{}`: {reason}", expr.display()))
                                    .with_code("E0320"),
                            );
                            0
                        }
                    },
                    slime_check::ConstLen::Infer(_) => 0,
                };
                Type::Array(Box::new(et), n as u32)
            }
            Ty::Slice(elem) => {
                let et = self.lower_checked_ty(elem);
                Type::Slice {
                    mutable: false,
                    elem: Box::new(et),
                }
            }
            Ty::View(inner) => {
                let inner = self.lower_checked_ty(inner);
                Type::Ref { mutable: false, inner: Box::new(inner) }
            }
            Ty::MutView(inner) => {
                let inner = match self.lower_checked_ty(inner) {
                    Type::Slice { elem, .. } => Type::Slice { mutable: true, elem },
                    other => other,
                };
                Type::Ref { mutable: true, inner: Box::new(inner) }
            }
            Ty::Fn { params, ret, .. } => {
                let p_tys: Vec<Type> = params
                    .iter()
                    .map(|(mode, t)| {
                        let inner = self.lower_checked_ty(t);
                        t10::abi_param_ty(&self.module, *mode, inner)
                    })
                    .collect();
                let sig = slime_mir::FuncSig {
                    params: p_tys,
                    ret: self.lower_checked_ty(ret),
                };
                Type::Func(self.module.intern_sig(sig))
            }
            _ => Type::Unit,
        }
    }

    #[inline]
    pub(crate) fn lookup_func(&self, did: &DefId) -> Option<FuncId> {
        let active = self.resolve_active_def(*did);
        self.external_func_map
            .map_or_else(|| self.func_map.get(&active).copied(), |m| m.get(&active).copied())
    }

    pub(crate) fn build_fn_header(&mut self, hir: &HirModule, f: &HirFn, id: FuncId) -> Function {
        let fn_name = mir_registered_name(hir, f);
        let ret_ty = if let Some(conc) = self
            .check
            .opaque_returns
            .as_deref()
            .and_then(|m| m.get(&f.def_id))
            .cloned()
        {
            self.lower_checked_ty(&conc)
        } else {
            f.ret
                .as_ref()
                .map(|r| self.lower_hir_type(r))
                .unwrap_or(Type::Unit)
        };
        let mut mfn = Function::new(fn_name, ret_ty, Self::mir_span(f.span));
        mfn.id = id;
        mfn.is_pub = f.vis.is_pub() || f.attrs.export.is_some();
        mfn.is_no_alloc = f.attrs.is_no_alloc;
        mfn.is_fast_math = f.attrs.is_fast_math;
        mfn.is_step = f.attrs.is_step;
        mfn.is_render = f.attrs.is_render;
        mfn.gpu_stage = f.attrs.gpu_stage.map(|s| match s {
            HirGpuStage::Vertex => GpuStage::Vertex,
            HirGpuStage::Fragment => GpuStage::Fragment,
            HirGpuStage::Compute => GpuStage::Compute,
        });
        mfn.needs = self.function_needs(f);
        let loans = slime_check::infer_fn_return_loans(hir, f);
        mfn.return_loan_shared_mask = loans.shared_mask;
        mfn.return_loan_mut_mask = loans.mut_mask;
        mfn.param_takes = f.params.iter().map(|p| p.mode == ParamMode::Take).collect();
        mfn.carried_transfer = slime_check::transfer_obligations_for_hir_fn(hir, f, &[]);
        for (i, p) in f.params.iter().enumerate() {
            let base_ty = if let Some(ref t) = p.ty {
                self.lower_hir_type(t)
            } else if p.is_self {
                let override_ty = self
                    .t10
                    .trait_self_override
                    .as_ref()
                    .filter(|(tid, _)| f.trait_id == Some(*tid))
                    .map(|(_, ty)| ty.clone());
                if let Some(ty) = override_ty {
                    self.lower_checked_ty(&ty)
                } else {
                    f.owner
                        .and_then(|o| {
                            self.struct_map
                                .get(&o)
                                .copied()
                                .map(Type::Struct)
                                .or_else(|| self.enum_map.get(&o).copied().map(Type::Enum))
                        })
                        .unwrap_or(Type::Unit)
                }
            } else {
                Type::Unit
            };
            let pty = if let Type::Slice { elem, .. } = base_ty {
                if p.mode == ParamMode::Mut {
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(Type::Slice {
                            mutable: true,
                            elem,
                        }),
                    }
                } else {
                    Type::Slice {
                        mutable: false,
                        elem,
                    }
                }
            } else if let Type::ColumnsView { elem_type, fields, .. } = base_ty {
                Type::ColumnsView {
                    mutable: p.mode == ParamMode::Mut,
                    elem_type,
                    fields,
                }
            } else if p.mode == ParamMode::Mut
                || (loans.borrows_param(i)
                    && !matches!(base_ty, Type::Ref { .. }))
                || (p.mode == ParamMode::Read && !self.module.is_type_copy(&base_ty)
                    && (matches!(base_ty, Type::Struct(_))
                        // A read-only match borrows. Built-in Option and
                        // Result also permit by-value payload transfers.
                        // Keep the call ABI consistent with the body.
                        || (matches!(base_ty, Type::Enum(_))
                            && self.module.type_needs_drop(&base_ty)
                            && !self.check.transfers.consumes_param(f.def_id, i))
                        || self.module.is_type_linear(&base_ty)
                        || p.ty.as_ref().is_some_and(|t|
                            slime_check::resolve_hir_type(self.hir, t).read_by_reference(self.hir))))
            {
                if matches!(base_ty, Type::Ref { .. }) {
                    base_ty
                } else {
                    Type::Ref {
                        mutable: p.mode == ParamMode::Mut || loans.borrows_mut(i),
                        inner: Box::new(base_ty),
                    }
                }
            } else {
                base_ty
            };
            let param = mfn.add_param(
                p.name.clone(),
                pty,
                p.mode == ParamMode::Mut,
                Self::mir_span(p.span),
            );
            if let Some(shape) = p.ty.as_ref().and_then(|ty| self.view_shape(ty)) {
                insert_local_shape(&mut mfn, param, shape);
            }
        }
        mfn
    }

    pub(crate) fn register_functions(&mut self) {
        let hir = self.hir;
        let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            if !self.is_def_active(did) {
                continue;
            }
            let f = &hir.fns[&did];
            if hir.def(did).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                let _ = self.register_extern_fn(did);
                continue;
            }
            // Skip generic templates, trait signatures/defaults, externs, lazy `std/` built-in methods, and `@gpu` entry points.
            if callbacks::is_template(f)
                || f.builtin_owner.is_some()
                || (f.trait_id.is_some() && f.owner.is_none())
                || f.body.is_none()
                || f.attrs.gpu_stage.is_some()
                || self.check.shader_only.contains(&did)
            {
                continue;
            }
            let next_id = FuncId(self.module.functions.len() as u32);
            let mfn = self.build_fn_header(hir, f, next_id);
            let fid = self.module.add_function(mfn);
            if f.attrs.is_cpu_gpu {
                self.module.cpu_gpu_fns.insert(fid);
            }
            if (self.hir.std_module.is_some() || !f.from_std)
                && (f.vis.is_pub() || f.attrs.export.is_some() || f.attrs.is_step)
            {
                self.module.entry_points.push(fid);
            }
            self.func_map.insert(did, fid);
        }
    }
}
