//! Function, generic parameter and struct field lowering.

use crate::forms::prelude::*;
use super::apply_where_clause_resolved;

struct ImplTraitBound {
    def_id: Option<DefId>,
    name: String,
    args: Vec<HirType>,
    fn_sig: Option<HirType>,
    span: Span,
}

impl<'a> LowerCtx<'a> {
    pub(crate) fn def_attrs(&self, id: DefId) -> ValidatedAttrs {
        self.defs
            .get(id.0 as usize)
            .map(|d| d.attrs.clone())
            .unwrap_or_default()
    }

    pub(crate) fn resolve_trait_bound_path(&self, path: &Path) -> (Option<String>, Option<DefId>) {
        let segs: Vec<String> = path.segments.iter().map(|s| s.ident.name.clone()).collect();
        match self.resolve_type_path(&segs, path.span) {
            Resolution::Def(id) => (Some(self.defs[id.0 as usize].name.clone()), Some(id)),
            _ => {
                let last = path.segments.last().map(|s| {
                    self.names
                        .symbol(s.span, &s.ident.name)
                        .unwrap_or(&s.ident.name)
                        .to_owned()
                });
                (last, None)
            }
        }
    }

    fn impl_trait_bounds(&mut self, ty: &TypeExpr) -> Option<Vec<ImplTraitBound>> {
        let TypeKind::Path(p) = &ty.kind else {
            return None;
        };
        if p.segments.len() != 1 || p.segments[0].ident.name != "impl" || p.segments[0].generics.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(p.segments[0].generics.len());
        for arg in &p.segments[0].generics {
            if let GenericArg::Type(bt) = arg {
                if let TypeKind::Path(bp) = &bt.kind {
                    let (bname, bid) = self.resolve_trait_bound_path(bp);
                    if let Some(name) = bname {
                        let fn_sig = self.lower_closure_bound_sig(bp, &name);
                        out.push(ImplTraitBound {
                            def_id: bid,
                            args: self.bound_arguments(bp, bid),
                            name,
                            fn_sig,
                            span: bt.span,
                        });
                    }
                }
            }
        }
        Some(out)
    }

    pub(super) fn lower_closure_bound_sig(&mut self, path: &Path, name: &str) -> Option<HirType> {
        if !matches!(name, "Fn" | "FnMut" | "FnOnce") || path.segments.len() != 1 {
            return None;
        }
        match path.segments[0].generics.as_slice() {
            [GenericArg::Type(inner)] if matches!(inner.kind, TypeKind::Fn { .. }) => {
                Some(self.lower_type(inner))
            }
            _ => None,
        }
    }

    pub(super) fn bound_arguments(&mut self, path: &Path, id: Option<DefId>) -> Vec<HirType> {
        match (id, path.segments.last()) {
            (Some(_), Some(seg)) => self.lower_generic_args(&seg.generics, false),
            _ => Vec::new(),
        }
    }

    pub(crate) fn lower_generic_params(
        &mut self,
        params: &[GenericParam],
        base_index: u32,
    ) -> (Vec<HirGenericParam>, HashMap<String, (u32, bool)>) {
        let mut out = Vec::new();
        // A bound can mention another parameter in this same declaration.
        let map: HashMap<_, _> = params.iter().enumerate().map(|(i, param)| {
            let (name, is_const) = match param {
                GenericParam::Type { name, .. } => (name, false),
                GenericParam::Const { name, .. } => (name, true),
            };
            (name.name.clone(), (base_index + i as u32, is_const))
        }).collect();
        self.type_param_scopes.push(map.clone());
        for (i, gp) in params.iter().enumerate() {
            let idx = base_index + i as u32;
            match gp {
                GenericParam::Type {
                    name, bounds, default, span,
                } => {
                    let mut bound_args = Vec::new();
                    let mut bound_names = Vec::new();
                    let mut bound_ids = Vec::new();
                    let mut fn_bounds = Vec::new();
                    for b in bounds {
                        if let TypeKind::Path(p) = &b.kind {
                            let (bname, bid) = self.resolve_trait_bound_path(p);
                            if let Some(n) = bname {
                                if let Some(sig) = self.lower_closure_bound_sig(p, &n) {
                                    fn_bounds.push((n.clone(), sig));
                                }
                                bound_args.push(self.bound_arguments(p, bid));
                                bound_names.push(n);
                                bound_ids.push(bid);
                            }
                        }
                    }
                    let default_ty = default.as_ref().map(|dt| Box::new(self.lower_type(dt)));
                    out.push(HirGenericParam {
                        index: idx,
                        name: name.name.clone(),
                        bounds: bound_names,
                        bound_ids,
                        bound_args,
                        fn_bounds,
                        is_const: false,
                        const_ty: None,
                        default_ty,
                        default_const: None,
                        span: *span,
                    });
                }
                GenericParam::Const {
                    name,
                    ty,
                    default,
                    span,
                } => {
                    let lowered_ty = self.lower_type(ty);
                    if !matches!(
                        &lowered_ty.kind,
                        HirTypeKind::Named {
                            res: Resolution::Builtin(BuiltinSym::Usize),
                            args,
                            ..
                        } if args.is_empty()
                    ) {
                        self.diagnostics.push(
                            Diagnostic::error("const generic parameter must have type `usize`")
                                .with_code("E0320")
                                .with_primary(ty.span, "expected `usize`"),
                        );
                    }
                    let default_const = default.as_ref().and_then(|def| {
                        match self.const_len_expr_from_ast(def) {
                            Some(expr) => match crate::normalize_const_len(&expr) {
                                Ok(norm) => Some(norm),
                                Err(reason) => {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!("invalid const generic default: {reason}"))
                                            .with_code("E0320")
                                            .with_primary(def.span, reason),
                                    );
                                    None
                                }
                            },
                            None => {
                                self.diagnostics.push(
                                    Diagnostic::error("const generic default must be a constant integer expression")
                                        .with_code("E0320")
                                        .with_primary(def.span, "expected constant expression"),
                                );
                                None
                            }
                        }
                    });
                    out.push(HirGenericParam {
                        index: idx,
                        name: name.name.clone(),
                        bounds: Vec::new(),
                        bound_ids: Vec::new(),
                        bound_args: Vec::new(),
                        fn_bounds: Vec::new(),
                        is_const: true,
                        const_ty: Some(Box::new(lowered_ty)),
                        default_ty: None,
                        default_const,
                        span: *span,
                    });
                }
            }
        }
        self.type_param_scopes.pop();
        (out, map)
    }

    pub(crate) fn lower_field(&mut self, f: &StructField) -> HirField {
        let attrs = validate_attrs(&f.attrs, false, &mut self.diagnostics);
        let ty = self.lower_type(&f.ty);
        let refinement = f.refinement.as_ref().map(|r| {
            self.push_scope();
            let _ = self.alloc_local("self".to_owned(), false, ParamMode::Read, f.span);
            let expr = self.lower_expr(r);
            self.pop_scope();
            expr
        });
        let default = f.default.as_ref().map(|d| {
            self.push_scope();
            let expr = self.lower_expr(d);
            self.pop_scope();
            expr
        });
        HirField {
            name: f.name.name.clone(),
            vis: f.vis,
            attrs,
            ty,
            refinement,
            default,
            span: f.span,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lower_fn(
        &mut self,
        def_id: DefId,
        f: &FnItem,
        vis: slime_syntax::ast::Visibility,
        attrs: ValidatedAttrs,
        owner: Option<DefId>,
        builtin_owner: Option<BuiltinSym>,
        trait_id: Option<DefId>,
        impl_generics: &[HirGenericParam],
        span: Span,
    ) -> HirFn {
        let first_local = self.locals.len() as u32;
        let first_node = self.next_hir_id;
        let (fn_generics, tp_map) =
            self.lower_generic_params(&f.generics, impl_generics.len() as u32);
        let mut generics = impl_generics.to_vec();
        generics.extend(fn_generics);
        apply_where_clause_resolved(self, &mut generics, f.where_clause.as_ref());
        self.type_param_scopes.push(tp_map);
        self.push_scope();

        let mut params = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let pattrs = crate::attrs::validate_param_attrs(&p.attrs, &mut self.diagnostics);
            self.has_shader_operations |= pattrs.binding.is_some();
            let ty = p
                .ty
                .as_ref()
                .map(|t| {
                    if let Some(impl_bounds) = self.impl_trait_bounds(t) {
                        let idx = generics.len() as u32;
                        let name = format!("__impl_{idx}");
                        let mut bounds = Vec::with_capacity(impl_bounds.len());
                        let mut bound_args = Vec::with_capacity(impl_bounds.len());
                        let mut bound_ids = Vec::with_capacity(impl_bounds.len());
                        let mut fn_bounds = Vec::new();
                        for ImplTraitBound { def_id: bid, name: bname, args, fn_sig, .. } in impl_bounds {
                            if let Some(sig) = fn_sig {
                                fn_bounds.push((bname.clone(), sig));
                            }
                            bound_args.push(args);
                            bounds.push(bname);
                            bound_ids.push(bid);
                        }
                        generics.push(HirGenericParam {
                            index: idx,
                            name: name.clone(),
                            bounds,
                            bound_ids,
                            bound_args,
                            fn_bounds,
                            is_const: false,
                            const_ty: None,
                            default_ty: None,
                            default_const: None,
                            span: t.span,
                        });
                        HirType {
                            id: self.alloc_hir_id(),
                            kind: HirTypeKind::Named {
                                res: Resolution::TypeParam(idx, name.clone()),
                                name,
                                args: Vec::new(),
                            },
                            attrs: ValidatedAttrs::default(),
                            span: t.span,
                        }
                    } else {
                        self.lower_type_at(t, true)
                    }
                })
                .or_else(|| {
                    if p.is_self {
                        let target_ast = self.self_impl_target.last()?.clone()?;
                        Some(self.lower_type_at(&target_ast, true))
                    } else {
                        None
                    }
                });
            let local = self.alloc_local(
                p.name.name.clone(),
                p.mode == ParamMode::Mut
                    || pattrs.storage == Some(crate::attrs::StorageAccess::ReadWrite),
                p.mode,
                p.span,
            );
            let refinement = p.refinement.as_ref().map(|r| {
                self.push_scope();
                let _ = self.alloc_local("self".to_owned(), false, ParamMode::Read, p.span);
                let expr = self.lower_expr(r);
                self.pop_scope();
                expr
            });
            let default = p.default.as_ref().map(|d| self.lower_expr(d));
            let from_sources = p
                .from_clause
                .as_ref()
                .map(|fc| fc.sources.iter().map(|id| id.name.clone()).collect())
                .unwrap_or_default();
            params.push(HirParam {
                local,
                name: p.name.name.clone(),
                attrs: pattrs,
                mode: p.mode,
                is_self: p.is_self,
                ty,
                from_sources,
                refinement,
                default,
                span: p.span,
            });
        }

        let (ret, opaque_ret_bounds) = match f.ret.as_ref() {
            Some(t) => {
                if let Some(bounds) = self.impl_trait_bounds(t) {
                    let bounds = bounds
                        .into_iter()
                        .map(|b| (b.def_id, b.name, b.span))
                        .collect();
                    (
                        Some(HirType {
                            id: self.alloc_hir_id(),
                            kind: HirTypeKind::Infer,
                            attrs: ValidatedAttrs::default(),
                            span: t.span,
                        }),
                        Some(bounds),
                    )
                } else {
                    (Some(self.lower_type(t)), None)
                }
            }
            None => (None, None),
        };
        let return_from = f.from_clause.as_ref().map(|fc| {
            fc.sources
                .iter()
                .map(|src| {
                    let lid = params
                        .iter()
                        .find(|p| p.name == src.name)
                        .map(|p| p.local);
                    (src.name.clone(), lid, src.span)
                })
                .collect()
        });
        let needs = f
            .needs
            .as_ref()
            .map(|n| {
                n.capabilities
                    .iter()
                    .filter_map(|p| p.segments.first().map(|s| s.ident.name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let body = f.body.as_ref().map(|b| self.lower_block(b));

        self.pop_scope();
        self.type_param_scopes.pop();

        HirFn {
            local_ids: first_local..self.locals.len() as u32,
            node_ids: first_node..self.next_hir_id,
            def_id,
            name: f.name.name.clone(),
            vis,
            attrs,
            generics,
            impl_generics_count: impl_generics.len(),
            params,
            ret,
            opaque_ret_bounds,
            return_from,
            needs,
            owner,
            builtin_owner,
            from_std: self.is_std_item(span),
            trait_id,
            body,
            span,
        }
    }
}
