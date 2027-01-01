//! Item-by-item HIR lowering pass.

use crate::forms::prelude::*;
use super::apply_where_clause_resolved;

impl<'a> LowerCtx<'a> {
    pub(crate) fn lower_all(&mut self, module: &Module) {
        self.lower_aliases(module);
        // Pre-pass: register method DefIds on impl blocks & traits so calls can forward-reference them.
        let mut alias_members = HashMap::new();
        let mut impl_method_ids: Vec<(usize, Vec<DefId>)> = Vec::new();
        let mut trait_method_ids: HashMap<DefId, Vec<DefId>> = HashMap::new();

        for (item_idx, item) in module.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Trait(t) => {
                    if let Some(&tid) = self.symbols.get(&t.name.name) {
                        let mut mids = Vec::new();
                        for ti in &t.items {
                            if let ItemKind::Fn(f) = &ti.kind {
                                let mattrs = crate::attrs::validate_fn_attrs(&ti.attrs, &mut self.diagnostics);
                                let mid = self.alloc_def(
                                    f.name.name.clone(),
                                    DefKind::Fn,
                                    ti.vis,
                                    mattrs,
                                    ti.span,
                                    hash_item(ti),
                                );
                                mids.push(mid);
                            }
                        }
                        trait_method_ids.insert(tid, mids);
                    }
                }
                ItemKind::Impl(imp) => {
                    let (declared, builtin_target, builtin_name) = match &imp.target.kind {
                        TypeKind::Path(p) => {
                            let path: Vec<_> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                            match self.resolve_type_path(&path, p.span) {
                                Resolution::Def(id) => (Some(id), None, None),
                                Resolution::Builtin(sym) if imp.trait_ref.is_none() => {
                                    (None, Some(sym), Some(path.join(".")))
                                }
                                _ => (None, None, None),
                            }
                        }
                        _ => (None, None, None),
                    };
                    if let (Some(_), Some(bname)) = (builtin_target, builtin_name.as_deref()) {
                        if !self.is_std_item(imp.target.span) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot define inherent `impl` on built-in type `{bname}`"
                                ))
                                .with_code("E0316")
                                .with_primary(
                                    imp.target.span,
                                    "only `std/` may attach inherent methods to built-in types",
                                ),
                            );
                        }
                    }
                    let target_def = declared.map(|id| self.constructor_def(id));
                    let trait_id = imp.trait_ref.as_ref().and_then(|tr| match &tr.kind {
                        TypeKind::Path(p) => {
                            let path: Vec<_> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                            match self.resolve_type_path(&path, p.span) {
                                Resolution::Def(id) => Some(id),
                                _ => None,
                            }
                        }
                        _ => None,
                    });
                    if let (Some(tdef), Some(tid)) = (target_def, trait_id) {
                        self.trait_impls_by_pair
                            .entry((tdef, tid))
                            .or_default()
                            .push(item.span);
                    }
                    let impl_attrs = validate_attrs(&item.attrs, false, &mut self.diagnostics);
                    let impl_when = match (&self.mod_attrs.when_cond, &impl_attrs.when_cond) {
                        (Some(m), Some(o)) => Some(slime_syntax::targets::TargetCond::conjoin(m.clone(), o.clone())),
                        (Some(m), None) => Some(m.clone()),
                        (None, Some(o)) => Some(o.clone()),
                        (None, None) => None,
                    };
                    let mut mids = Vec::new();
                    for ii in &imp.items {
                        if let ItemKind::Fn(f) = &ii.kind {
                            let mut mattrs = crate::attrs::validate_fn_attrs(&ii.attrs, &mut self.diagnostics);
                            if let Some(iw) = &impl_when {
                                mattrs.when_cond = Some(match mattrs.when_cond.take() {
                                    Some(own) => slime_syntax::targets::TargetCond::conjoin(iw.clone(), own),
                                    None => iw.clone(),
                                });
                            }
                            let mid = self.alloc_def(
                                f.name.name.clone(),
                                DefKind::Fn,
                                ii.vis,
                                mattrs,
                                ii.span,
                                hash_item(ii),
                            );
                            if let Some(sym) = builtin_target.filter(|_| self.is_std_item(imp.target.span)) {
                                if let Some(prev_mid) = self
                                    .builtin_inherent_methods
                                    .insert((sym, f.name.name.clone()), mid)
                                {
                                    let prev_span = self
                                        .defs
                                        .get(prev_mid.0 as usize)
                                        .map(|d| d.span)
                                        .unwrap_or(ii.span);
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "conflicting built-in inherent method `{}` in `std/`",
                                            f.name.name
                                        ))
                                        .with_code("E0316")
                                        .with_primary(ii.span, "duplicate method definition here")
                                        .with_secondary(prev_span, "first method definition here"),
                                    );
                                }
                            } else if let Some(owner) = declared {
                                let tdef = self.method_owner(owner, trait_id, f);
                                // Two declarations on the same alias conflict
                                // even if only one takes a receiver.
                                let prior = if trait_id.is_none() && self.type_aliases.contains_key(&owner) {
                                    alias_members.insert((owner, f.name.name.clone()), mid)
                                } else {
                                    None
                                };
                                if let Some(tid) = trait_id {
                                    let prev_cond_mid = self
                                        .all_trait_impl_methods
                                        .get(&(tdef, f.name.name.clone()))
                                        .and_then(|cands| {
                                            cands.iter().find_map(|c| {
                                                if c.trait_id != tid {
                                                    return None;
                                                }
                                                let both_cond = self
                                                    .defs
                                                    .get(c.fn_id.0 as usize)
                                                    .zip(self.defs.get(mid.0 as usize))
                                                    .is_some_and(|(a, b)| {
                                                        a.attrs.when_cond.is_some()
                                                            && b.attrs.when_cond.is_some()
                                                    });
                                                both_cond.then_some(c.fn_id)
                                            })
                                        });
                                    if let Some(prev_mid) = prev_cond_mid {
                                        self.cond_groups
                                            .entry(prev_mid)
                                            .or_insert_with(|| vec![prev_mid])
                                            .push(mid);
                                    } else {
                                        self.all_trait_impl_methods
                                            .entry((tdef, f.name.name.clone()))
                                            .or_default()
                                            .push(TraitMethodCandidate {
                                                trait_id: tid,
                                                fn_id: mid,
                                                span: ii.span,
                                            });
                                        self.trait_impl_methods
                                            .entry((tdef, f.name.name.clone()))
                                            .or_insert((tid, mid));
                                    }
                                } else if let Some(prev_mid) = prior.or_else(||
                                    self.inherent_methods.get(&(tdef, f.name.name.clone())).copied())
                                {
                                    let both_cond = self.defs.get(prev_mid.0 as usize)
                                        .zip(self.defs.get(mid.0 as usize))
                                        .is_some_and(|(a, b)| a.attrs.when_cond.is_some() && b.attrs.when_cond.is_some());
                                    if both_cond {
                                        self.cond_groups
                                            .entry(prev_mid)
                                            .or_insert_with(|| vec![prev_mid])
                                            .push(mid);
                                    } else {
                                        let prev_span = self
                                            .defs
                                            .get(prev_mid.0 as usize)
                                            .map(|d| d.span)
                                            .unwrap_or(ii.span);
                                        self.duplicate_inherent_methods.push((
                                            tdef,
                                            f.name.name.clone(),
                                            prev_span,
                                            ii.span,
                                        ));
                                    }
                                } else {
                                    self.inherent_methods
                                        .insert((tdef, f.name.name.clone()), mid);
                                }
                            }
                            mids.push(mid);
                        }
                    }
                    impl_method_ids.push((item_idx, mids));
                }
                _ => {}
            }
        }

        // All free functions, methods and externs now have definitions.
        // Avoid rehashing and moving their lowered bodies during insertion.
        self.fns.reserve(self.defs.iter().filter(|d| d.kind == DefKind::Fn).count());
        let mut impl_cursor = 0usize;
        for (item_idx, item) in module.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Mod(m) => {
                    if let Some(items) = &m.body {
                        for sub in items {
                            if let ItemKind::Impl(imp) = &sub.kind {
                                if imp.trait_ref.is_none() {
                                    if let TypeKind::Path(p) = &imp.target.kind {
                                        let path: Vec<_> = p.segments.iter().map(|s| s.ident.name.clone()).collect();
                                        if matches!(self.resolve_type_path(&path, p.span), Resolution::Builtin(_)) {
                                            self.diagnostics.push(
                                                Diagnostic::error(format!(
                                                    "cannot define inherent `impl` on built-in type `{}`",
                                                    path.join(".")
                                                ))
                                                .with_code("E0316")
                                                .with_primary(
                                                    imp.target.span,
                                                    "only `std/` may attach inherent methods to built-in types",
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(&id) = self.symbols.get(&m.name.name) {
                        self.items.push(HirItem::Mod(id));
                    }
                }
                ItemKind::Use(_) => {}
                ItemKind::Struct(s) => {
                    if let Some(&def_id) = self.symbols.get(&s.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let (mut generics, tp_map) = self.lower_generic_params(&s.generics, 0);
                        apply_where_clause_resolved(self, &mut generics, s.where_clause.as_ref());
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let fields = match &s.body {
                            StructBody::Named(fs) => fs.iter().map(|f| self.lower_field(f)).collect(),
                            StructBody::Tuple(fields) => fields.iter().enumerate().map(|(i, field)| HirField {
                                name: i.to_string(),
                                vis: field.vis,
                                attrs: validate_attrs(&field.attrs, false, &mut self.diagnostics),
                                ty: self.lower_type(&field.ty),
                                refinement: None,
                                default: None,
                                span: field.span,
                            }).collect(),
                            StructBody::Unit => Vec::new(),
                        };
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.structs.insert(
                            def_id,
                            HirStruct {
                                is_view: s.is_view,
                                def_id,
                                name: s.name.name.clone(),
                                attrs,
                                generics,
                                fields,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Struct(def_id));
                    }
                }
                ItemKind::Enum(e) => {
                    if let Some(&def_id) = self.symbols.get(&e.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let (mut generics, tp_map) = self.lower_generic_params(&e.generics, 0);
                        apply_where_clause_resolved(self, &mut generics, e.where_clause.as_ref());
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let mut variants = Vec::new();
                        for (idx, v) in e.variants.iter().enumerate() {
                            let vid = self
                                .enum_variant_ids
                                .get(&(def_id, v.name.name.clone()))
                                .map(|x| x.0)
                                .unwrap_or(def_id);
                            let kind = match &v.kind {
                                EnumVariantKind::Unit => HirVariantKind::Unit,
                                EnumVariantKind::Tuple(ts) => HirVariantKind::Tuple(
                                    ts.iter().map(|t| self.lower_type(&t.ty)).collect(),
                                ),
                                EnumVariantKind::Struct(fs) => HirVariantKind::Struct(
                                    fs.iter().map(|f| self.lower_field(f)).collect(),
                                ),
                            };
                            let vattrs = validate_attrs(&v.attrs, false, &mut self.diagnostics);
                            variants.push(HirVariant {
                                def_id: vid,
                                index: idx,
                                name: v.name.name.clone(),
                                kind,
                                attrs: vattrs,
                                span: v.span,
                            });
                        }
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.enums.insert(
                            def_id,
                            HirEnum {
                                def_id,
                                name: e.name.name.clone(),
                                attrs,
                                generics,
                                variants,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Enum(def_id));
                    }
                }
                ItemKind::Fn(f) => {
                    if let Some(def_id) = self.item_def_id(item.span, &f.name.name) {
                        let attrs = self.def_attrs(def_id);
                        let hir_fn =
                            self.lower_fn(def_id, f, item.vis, attrs, None, None, None, &[], item.span);
                        self.fns.insert(def_id, hir_fn);
                        self.items.push(HirItem::Fn(def_id));
                    }
                }
                ItemKind::Trait(t) => {
                    if let Some(&def_id) = self.symbols.get(&t.name.name) {
                        let (mut generics, tp_map) = self.lower_generic_params(&t.generics, 0);
                        apply_where_clause_resolved(self, &mut generics, t.where_clause.as_ref());
                        let mut supertraits = Vec::new();
                        let mut supertrait_ids = Vec::new();
                        let mut supertrait_spans = Vec::new();
                        let mut builtin_supertraits = Vec::new();
                        for st in &t.supertraits {
                            if let TypeKind::Path(p) = &st.kind {
                                let (bname, bid) = self.resolve_trait_bound_path(p);
                                if let Some(name) = bname {
                                    supertraits.push(name.clone());
                                    supertrait_spans.push(st.span);
                                    if let Some(id) = bid {
                                        supertrait_ids.push(id);
                                    } else {
                                        builtin_supertraits.push(name);
                                    }
                                }
                            }
                        }
                        self.type_param_scopes.push(tp_map);
                        self.self_type_stack.push(Some(def_id));
                        let mids = trait_method_ids.remove(&def_id).unwrap_or_default();
                        let mut assoc_types = Vec::new();
                        let mut assoc_consts = Vec::new();
                        let mut m_idx = 0usize;
                        for ti in &t.items {
                            match &ti.kind {
                                ItemKind::Fn(f) => {
                                    if let Some(&mid) = mids.get(m_idx) {
                                        let mattrs = self.def_attrs(mid);
                                        let hir_fn = self.lower_fn(
                                            mid,
                                            f,
                                            ti.vis,
                                            mattrs,
                                            None,
                                            None,
                                            Some(def_id),
                                            &generics,
                                            ti.span,
                                        );
                                        self.fns.insert(mid, hir_fn);
                                    }
                                    m_idx += 1;
                                }
                                ItemKind::TypeAlias(ta) => {
                                    let (mut ta_generics, ta_tp) =
                                        self.lower_generic_params(&ta.generics, generics.len() as u32);
                                    apply_where_clause_resolved(self, &mut ta_generics, ta.where_clause.as_ref());
                                    let mut bounds = Vec::new();
                                    let mut bound_ids = Vec::new();
                                    for b in &ta.bounds {
                                        if let TypeKind::Path(p) = &b.kind {
                                            let (bname, bid) = self.resolve_trait_bound_path(p);
                                            if let Some(n) = bname {
                                                bounds.push(n);
                                                bound_ids.push(bid);
                                            }
                                        }
                                    }
                                    self.type_param_scopes.push(ta_tp);
                                    let target = ta.ty.as_ref().map(|ty| self.lower_type(ty));
                                    self.type_param_scopes.pop();
                                    assoc_types.push(HirAssocType {
                                        name: ta.name.name.clone(),
                                        generics: ta_generics,
                                        bounds,
                                        bound_ids,
                                        target,
                                        span: ti.span,
                                    });
                                }
                                ItemKind::Const(c) => {
                                    let ty = self.lower_type(&c.ty);
                                    let integer = c.value.as_ref().and_then(|v| {
                                        self.const_len_expr_from_ast(v)
                                            .and_then(|e| crate::normalize_const_len(&e).ok())
                                            .and_then(|e| match e {
                                                ConstLenExpr::Lit(n) => Some(n as i128),
                                                _ => None,
                                            })
                                    });
                                    let value = c.value.as_ref().map(|v| self.lower_expr(v));
                                    assoc_consts.push(HirAssocConst {
                                        name: c.name.name.clone(),
                                        ty,
                                        value,
                                        integer,
                                        span: ti.span,
                                    });
                                }
                                _ => {}
                            }
                        }
                        self.self_type_stack.pop();
                        self.type_param_scopes.pop();
                        self.traits.insert(
                            def_id,
                            HirTrait {
                                def_id,
                                name: t.name.name.clone(),
                                generics,
                                supertraits,
                                supertrait_ids,
                                supertrait_spans,
                                builtin_supertraits,
                                methods: mids,
                                assoc_types,
                                assoc_consts,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Trait(def_id));
                    }
                }
                ItemKind::Impl(imp) => {
                    let (mut impl_generics, tp_map) = self.lower_generic_params(&imp.generics, 0);
                    apply_where_clause_resolved(self, &mut impl_generics, imp.where_clause.as_ref());
                    self.type_param_scopes.push(tp_map);
                    let target = self.lower_type(&imp.target);
                    let (declared, builtin_owner) = match &target.kind {
                        HirTypeKind::Named {
                            res: Resolution::Def(d),
                            ..
                        } => (Some(*d), None),
                        HirTypeKind::Named {
                            res: Resolution::Builtin(sym),
                            ..
                        } if imp.trait_ref.is_none() && self.is_std_item(imp.target.span) => (None, Some(*sym)),
                        _ => (None, None),
                    };
                    let target_def = declared.map(|id| self.constructor_def(id));
                    let trait_id = imp.trait_ref.as_ref().and_then(|tr| {
                        let ht = self.lower_type(tr);
                        match ht.kind {
                            HirTypeKind::Named {
                                res: Resolution::Def(d),
                                ..
                            } => Some(d),
                            HirTypeKind::Named { name, .. } => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("cannot find trait `{name}` in this scope"))
                                        .with_code("E0211")
                                        .with_primary(tr.span, "unresolved trait"),
                                );
                                None
                            }
                            _ => None,
                        }
                    });
                    self.self_type_stack.push(declared);
                    // Both implicit receivers and explicit Self refer to the
                    // applied impl target, including renamed parameters.
                    let applied = matches!(
                        &target.kind,
                        HirTypeKind::Named { res: Resolution::Def(_), args, .. } if !args.is_empty()
                    );
                    self.self_impl_target.push(
                        (builtin_owner.is_some() || applied).then(|| imp.target.clone()),
                    );

                    let mids = impl_method_ids
                        .get(impl_cursor)
                        .filter(|(idx, _)| *idx == item_idx)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    impl_cursor += 1;

                    let mut assoc_types = Vec::new();
                    let mut assoc_consts = Vec::new();
                    let mut m_idx = 0usize;
                    for ii in &imp.items {
                        match &ii.kind {
                            ItemKind::Fn(f) => {
                                if let Some(&mid) = mids.get(m_idx) {
                                    let mattrs = self.def_attrs(mid);
                                    let hir_fn = self.lower_fn(
                                        mid,
                                        f,
                                        ii.vis,
                                        mattrs,
                                        declared.map(|owner| self.method_owner(owner, trait_id, f)),
                                        builtin_owner,
                                        trait_id,
                                        &impl_generics,
                                        ii.span,
                                    );
                                    self.fns.insert(mid, hir_fn);
                                }
                                m_idx += 1;
                            }
                            ItemKind::TypeAlias(ta) => {
                                let (mut ta_generics, ta_tp) =
                                    self.lower_generic_params(&ta.generics, impl_generics.len() as u32);
                                apply_where_clause_resolved(self, &mut ta_generics, ta.where_clause.as_ref());
                                self.type_param_scopes.push(ta_tp);
                                let target_ty = ta.ty.as_ref().map(|ty| self.lower_type(ty));
                                self.type_param_scopes.pop();
                                assoc_types.push(HirAssocType {
                                    name: ta.name.name.clone(),
                                    generics: ta_generics,
                                    bounds: Vec::new(),
                                    bound_ids: Vec::new(),
                                    target: target_ty,
                                    span: ii.span,
                                });
                            }
                            ItemKind::Const(c) => {
                                let ty = self.lower_type(&c.ty);
                                let integer = c.value.as_ref().and_then(|v| {
                                    self.const_len_expr_from_ast(v)
                                        .and_then(|e| crate::normalize_const_len(&e).ok())
                                        .and_then(|e| match e {
                                            ConstLenExpr::Lit(n) => Some(n as i128),
                                            _ => None,
                                        })
                                });
                                let value = c.value.as_ref().map(|v| self.lower_expr(v));
                                assoc_consts.push(HirAssocConst {
                                    name: c.name.name.clone(),
                                    ty,
                                    value,
                                    integer,
                                    span: ii.span,
                                });
                            }
                            _ => {}
                        }
                    }

                    let trait_args = imp
                        .trait_ref
                        .as_ref()
                        .and_then(|tr| match &tr.kind {
                            TypeKind::Path(p) => p.segments.last().map(|s| {
                                self.lower_generic_args(&s.generics, false)
                            }),
                            _ => None,
                        })
                        .unwrap_or_default();
                    self.self_impl_target.pop();
                    self.self_type_stack.pop();
                    self.type_param_scopes.pop();
                    let impl_attrs = validate_attrs(&item.attrs, false, &mut DiagnosticBag::new());
                    let impl_when = match (&self.mod_attrs.when_cond, &impl_attrs.when_cond) {
                        (Some(m), Some(o)) => Some(slime_syntax::targets::TargetCond::conjoin(m.clone(), o.clone())),
                        (Some(m), None) => Some(m.clone()),
                        (None, Some(o)) => Some(o.clone()),
                        (None, None) => None,
                    };
                    let impl_idx = self.impls.len();
                    self.impls.push(HirImpl {
                        generics: impl_generics,
                        trait_id,
                        trait_args,
                        target,
                        target_def,
                        methods: mids,
                        assoc_types,
                        assoc_consts,
                        when_cond: impl_when,
                        span: item.span,
                    });
                    self.items.push(HirItem::Impl(impl_idx));
                }
                ItemKind::Capability(c) => {
                    if let Some(&def_id) = self.symbols.get(&c.name.name) {
                        let mut ops = HashMap::new();
                        for ci in &c.items {
                            if let ItemKind::Fn(f) = &ci.kind {
                                let attrs = validate_attrs(&ci.attrs, false, &mut self.diagnostics);
                                let oid = self.alloc_def(
                                    f.name.name.clone(),
                                    DefKind::Fn,
                                    ci.vis,
                                    attrs.clone(),
                                    ci.span,
                                    hash_item(ci),
                                );
                                let hir_fn = self.lower_fn(
                                    oid,
                                    f,
                                    ci.vis,
                                    attrs,
                                    None,
                                    None,
                                    None,
                                    &[],
                                    ci.span,
                                );
                                self.fns.insert(oid, hir_fn);
                                ops.insert(f.name.name.clone(), oid);
                            }
                        }
                        self.capabilities.insert(
                            c.name.name.clone(),
                            HirCapability {
                                def_id,
                                name: c.name.name.clone(),
                                ops,
                                span: item.span,
                            },
                        );
                        self.items.push(HirItem::Capability(c.name.name.clone()));
                    }
                }
                ItemKind::TypeAlias(t) => {
                    if let Some(def_id) = self.item_def_id(item.span, &t.name.name) {
                        self.items.push(HirItem::TypeAlias(def_id));
                    }
                }
                ItemKind::Const(c) => {
                    if let Some(def_id) = self.item_def_id(item.span, &c.name.name) {
                        self.lower_constant(def_id, c, item.span);
                    }
                }
                ItemKind::Extern(ext) => {
                    for sub in &ext.items {
                        if let ItemKind::Fn(f) = &sub.kind {
                            if let Some(def_id) = self.item_def_id(sub.span, &f.name.name) {
                                let attrs = self.def_attrs(def_id);
                                let hir_fn = self.lower_fn(
                                    def_id,
                                    f,
                                    item.vis,
                                    attrs,
                                    None,
                                    None,
                                    None,
                                    &[],
                                    sub.span,
                                );
                                self.fns.insert(def_id, hir_fn);
                                self.items.push(HirItem::ExternFn(def_id));
                            }
                        }
                    }
                }
                ItemKind::Test(t) => {
                    let mut attrs = crate::attrs::validate_test_attrs(&item.attrs, &mut self.diagnostics);
                    if let Some(mod_cond) = &self.mod_attrs.when_cond {
                        attrs.when_cond = Some(match attrs.when_cond.take() {
                            Some(own) => slime_syntax::targets::TargetCond::conjoin(mod_cond.clone(), own),
                            None => mod_cond.clone(),
                        });
                    }
                    let test_when = attrs.when_cond.clone();
                    let def_id = self.alloc_def(
                        t.name.clone(),
                        DefKind::Test,
                        item.vis,
                        attrs,
                        item.span,
                        hash_item(item),
                    );
                    let needs = t
                        .needs
                        .as_ref()
                        .map(|n| {
                            n.capabilities
                                .iter()
                                .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    self.push_scope();
                    let first_node = self.next_hir_id;
                    let mut params = Vec::with_capacity(t.params.len());
                    for p in &t.params {
                        let ty = self.lower_type(&p.ty);
                        let local = self.alloc_local(p.name.name.clone(), false, ParamMode::Read, p.span);
                        params.push(HirTestParam {
                            local,
                            name: p.name.name.clone(),
                            ty,
                            span: p.span,
                        });
                    }
                    let body = self.lower_block(&t.body);
                    self.pop_scope();
                    let idx = self.tests.len();
                    self.tests.push(HirTest {
                        node_ids: first_node..self.next_hir_id,
                        def_id,
                        name: t.name.clone(),
                        params,
                        needs,
                        replay: t.replay.clone(),
                        releases: t.releases.clone(),
                        when_cond: test_when,
                        body,
                        span: item.span,
                    });
                    self.items.push(HirItem::Test(idx));
                }
                ItemKind::Error(s) => self.items.push(HirItem::Error(*s)),
            }
        }
    }
}
