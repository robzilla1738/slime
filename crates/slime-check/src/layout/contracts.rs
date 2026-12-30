use super::*;


impl Checker<'_> {
    pub(crate) fn validate_type_contracts(&mut self) {
        // Check conflicting `impl Trait for Type` blocks (`E0316`),
        // distinguishing distinct trait type arguments (e.g. `From<ErrA>` vs `From<ErrB>`).
        let mut impl_groups: HashMap<(DefId, DefId, Vec<String>), Vec<Span>> = HashMap::new();
        for imp in &self.hir.impls {
            if let (Some(tdef), Some(tid)) = (imp.target_def, imp.trait_id) {
                let arg_keys: Vec<String> = imp
                    .trait_args
                    .iter()
                    .map(|a| self.lower_hir_type(a).display(self.hir))
                    .collect();
                impl_groups.entry((tdef, tid, arg_keys)).or_default().push(imp.span);
            }
        }
        let mut impl_pairs: Vec<_> = impl_groups.into_iter().collect();
        impl_pairs.sort_by_key(|((t, tr, _), _)| (t.0, tr.0));
        for ((target_def, trait_id, _), spans) in impl_pairs {
            if spans.len() > 1 {
                let target_name = self
                    .hir
                    .def(target_def)
                    .map(|d| d.name.as_str())
                    .unwrap_or("?");
                let trait_name = self
                    .hir
                    .def(trait_id)
                    .map(|d| d.name.as_str())
                    .unwrap_or("?");
                let first_span = spans[0];
                for &dup_span in &spans[1..] {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "conflicting implementation of trait `{trait_name}` for type `{target_name}`"
                        ))
                        .with_code("E0316")
                        .with_primary(dup_span, "conflicting implementation here")
                        .with_secondary(first_span, "first implementation here")
                        .with_help(format!(
                            "remove the duplicate `impl {trait_name} for {target_name}` block"
                        )),
                    );
                }
            }
        }
        // Check duplicate inherent method definitions (`E0316`).
        for (target_def, mname, first_span, dup_span) in &self.hir.duplicate_inherent_methods {
            let target_name = self
                .hir
                .def(*target_def)
                .map(|d| d.name.as_str())
                .unwrap_or("?");
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "conflicting inherent method `{mname}` for type `{target_name}`"
                ))
                .with_code("E0316")
                .with_primary(*dup_span, "duplicate method definition here")
                .with_secondary(*first_span, "first method definition here")
                .with_help("rename or remove the duplicate method definition"),
            );
        }

        super::cycles::check(self.hir, &mut self.diagnostics);
        let enums: Vec<_> = self.hir.enums.values().cloned().collect();
        for e in &enums {
            for v in &e.variants {
                match &v.kind {
                    HirVariantKind::Unit => {}
                    HirVariantKind::Tuple(ts) => {
                        for t in ts {
                            let ty = resolve_hir_type(self.hir, t);
                            self.check_ptr_ty_trusted(&ty, t.span);
                        }
                    }
                    HirVariantKind::Struct(fs) => {
                        for f in fs {
                            let ty = resolve_hir_type(self.hir, &f.ty);
                            self.check_ptr_ty_trusted(&ty, f.span);
                        }
                    }
                }
            }
        }
        let structs: Vec<_> = self.hir.structs.values().cloned().collect();
        for s in &structs {
            self.validate_derives(s.def_id);
            for field in &s.fields {
                let fty = resolve_hir_type(self.hir, &field.ty);
                self.check_ptr_ty_trusted(&fty, field.span);
            }
            if s.attrs.is_linear && (s.attrs.is_copy || s.attrs.is_params) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`@linear` struct `{}` cannot also be marked `@copy` or `@params`",
                        s.name
                    ))
                    .with_code("E_LINEAR_COPY")
                    .with_primary(s.span, "conflicting `@copy`/`@linear` attributes")
                    .with_help("remove `@copy`/`@params` for must-consume resources, or remove `@linear` for copyable data"),
                );
            }
            if s.attrs.is_copy {
                for field in &s.fields {
                    let fty = self.lower_hir_type(&field.ty);
                    let mut visiting = HashSet::new();
                    visiting.insert(s.def_id);
                    if let Some(reason) = self.find_non_copy_path(&fty, &field.name, &mut visiting)
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@copy` struct `{}` cannot contain non-`Copy` field `{}`",
                                s.name, reason.0
                            ))
                            .with_code("E0401")
                            .with_primary(field.span, reason.1)
                            .with_help("remove `@copy` or replace the field with a `Copy` type (e.g., `Id<T>`, fixed array, or scalar)"),
                        );
                    }
                }
            }
            if s.is_view {
                for field in &s.fields {
                    let fty = self.lower_hir_type(&field.ty);
                    if views::contains_mut_view_in(self.hir, &fty) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "view struct `{}` field `{}` cannot contain mutable view `{}`",
                                s.name,
                                field.name,
                                fty.display(self.hir)
                            ))
                            .with_code("E0405")
                            .with_primary(field.span, "mutable view inside `view struct`")
                            .with_help("use shared `view T`, `str`, or `[T]` fields inside `view struct`"),
                        );
                    }
                }
            } else if !s.attrs.is_world {
                for field in &s.fields {
                    let fty = self.lower_hir_type(&field.ty);
                    if views::contains_return_view_in(self.hir, &fty) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "struct `{}` holds borrowed view field `{}` of type `{}` and must be declared `view struct`",
                                s.name,
                                field.name,
                                fty.display(self.hir)
                            ))
                            .with_code("E0401")
                            .with_primary(field.span, "borrowed view inside plain struct")
                            .with_help(format!(
                                "declare `view struct {}` or store `StrSpan`/`ByteSpan` or `Owned<V>` instead",
                                s.name
                            )),
                        );
                    }
                }
            }
            if s.attrs.is_world {
                for field in &s.fields {
                    let fty = self.lower_hir_type(&field.ty);
                    let mut visiting = HashSet::new();
                    visiting.insert(s.def_id);
                    if let Some((path, why)) =
                        self.find_non_world_path(&fty, &field.name, &mut visiting)
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@world` struct `{}` contains non-world field `{path}`",
                                s.name
                            ))
                            .with_code("E0402")
                            .with_primary(field.span, why)
                            .with_help("store owned values or stable handle keys (`Id<T>`) inside `@world` structs"),
                        );
                    }
                }
            }
            for field in &s.fields {
                let fty = self.lower_hir_type(&field.ty);
                if let Some(ref pred) = field.refinement {
                    self.check_refinement_pred(pred, &fty);
                }
                if let Some(ref def_expr) = field.default {
                    let dty = self.check_expr(def_expr, Some(&fty));
                    if !self.tctx.unify_coerce(&dty, &fty) {
                        self.type_mismatch(def_expr.span, &fty, &dty);
                    }
                    if let Some(ref pred) = field.refinement {
                        self.check_literal_refinement(pred, def_expr, &field.name);
                    }
                }
            }
        }

        let enums: Vec<_> = self.hir.enums.values().cloned().collect();
        for e in &enums {
            self.validate_derives(e.def_id);
            if e.attrs.is_linear && e.attrs.is_copy {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`@linear` enum `{}` cannot also be marked `@copy`",
                        e.name
                    ))
                    .with_code("E_LINEAR_COPY")
                    .with_primary(e.span, "conflicting `@copy`/`@linear` attributes")
                    .with_help("remove `@copy` for must-consume resources, or remove `@linear` for copyable data"),
                );
            }
            if e.attrs.is_copy {
                for v in &e.variants {
                    let mut visiting = HashSet::new();
                    visiting.insert(e.def_id);
                    match &v.kind {
                        HirVariantKind::Unit => {}
                        HirVariantKind::Tuple(ts) => {
                            for (i, t) in ts.iter().enumerate() {
                                let ty = self.lower_hir_type(t);
                                let path = format!("{}.{i}", v.name);
                                if let Some((p, why)) =
                                    self.find_non_copy_path(&ty, &path, &mut visiting)
                                {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "`@copy` enum `{}` cannot contain non-`Copy` payload `{p}`",
                                            e.name
                                        ))
                                        .with_code("E0401")
                                        .with_primary(t.span, why),
                                    );
                                }
                            }
                        }
                        HirVariantKind::Struct(fs) => {
                            for f in fs {
                                let ty = self.lower_hir_type(&f.ty);
                                let path = format!("{}.{}", v.name, f.name);
                                if let Some((p, why)) =
                                    self.find_non_copy_path(&ty, &path, &mut visiting)
                                {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "`@copy` enum `{}` cannot contain non-`Copy` field `{p}`",
                                            e.name
                                        ))
                                        .with_code("E0401")
                                        .with_primary(f.span, why),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn find_non_copy_path(
        &self,
        ty: &Ty,
        path: &str,
        visiting: &mut HashSet<DefId>,
    ) -> Option<(String, String)> {
        match ty {
            Ty::String | Ty::Str | Ty::VecList(_) | Ty::Table(_) | Ty::Columns(_) | Ty::Map(_, _) | Ty::MapEntry(_, _) | Ty::Set(_) | Ty::Owned(_) | Ty::Shared(_) | Ty::Box(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) => {
                Some((
                    path.to_owned(),
                    format!("type `{}` owns heap/borrowed storage and is not `Copy`", ty.display(self.hir)),
                ))
            }
            Ty::Slice(_) | Ty::ColumnsView { .. } | Ty::Fn { .. } | Ty::Tape(_) | Ty::Run(_, _) | Ty::Branch(_, _, _) => {
                Some((
                    path.to_owned(),
                    format!("type `{}` is not `Copy`", ty.display(self.hir)),
                ))
            }
            Ty::Array(elem, _) => self.find_non_copy_path(elem, &format!("{path}[]"), visiting),
            Ty::Option(inner) => self.find_non_copy_path(inner, path, visiting),
            Ty::Result(ok, err) => self
                .find_non_copy_path(ok, path, visiting)
                .or_else(|| self.find_non_copy_path(err, path, visiting)),
            Ty::Tuple(elems) => {
                for (i, e) in elems.iter().enumerate() {
                    if let Some(bad) = self.find_non_copy_path(e, &format!("{path}.{i}"), visiting) {
                        return Some(bad);
                    }
                }
                None
            }
            Ty::Named(id, _) => {
                let def = self.hir.def(*id)?;
                if !def.attrs.is_copy {
                    return Some((
                        path.to_owned(),
                        format!("`{}` is not marked `@copy`", def.name),
                    ));
                }
                if !visiting.insert(*id) {
                    return None;
                }
                let bad = if let Some(s) = self.hir.structs.get(id) {
                    s.fields.iter().find_map(|f| {
                        let fty = self.lower_hir_type(&f.ty);
                        self.find_non_copy_path(&fty, &format!("{path}.{}", f.name), visiting)
                    })
                } else {
                    None
                };
                visiting.remove(id);
                bad
            }
            _ => None,
        }
    }

    pub(crate) fn find_non_world_path(
        &self,
        ty: &Ty,
        path: &str,
        visiting: &mut HashSet<DefId>,
    ) -> Option<(String, String)> {
        match ty {
            Ty::Slice(_) | Ty::ColumnsView { .. } => Some((
                path.to_owned(),
                "borrowed views cannot be stored in `@world` state".to_owned(),
            )),
            Ty::Str => Some((
                path.to_owned(),
                "borrowed `str` views cannot be stored in `@world` state; use owned `String`".to_owned(),
            )),
            Ty::Fn { .. } => Some((
                path.to_owned(),
                "closures and function values cannot be stored in `@world` state".to_owned(),
            )),
            Ty::Capability(name) => Some((
                path.to_owned(),
                format!("capability `{name}` is a live host handle and cannot enter `@world` state"),
            )),
            Ty::Array(elem, _) | Ty::VecList(elem) | Ty::Table(elem) | Ty::Columns(elem) | Ty::Set(elem) | Ty::Option(elem) | Ty::Owned(elem) | Ty::Shared(elem) | Ty::Box(elem) | Ty::Secret(elem) | Ty::Chan(elem) | Ty::Lock(elem) | Ty::Iter(elem) => {
                self.find_non_world_path(elem, path, visiting)
            }
            Ty::Map(k, v) | Ty::MapEntry(k, v) | Ty::Result(k, v) => self
                .find_non_world_path(k, path, visiting)
                .or_else(|| self.find_non_world_path(v, path, visiting)),
            Ty::Tuple(elems) => {
                for (i, e) in elems.iter().enumerate() {
                    if let Some(bad) = self.find_non_world_path(e, &format!("{path}.{i}"), visiting) {
                        return Some(bad);
                    }
                }
                None
            }
            Ty::Named(id, _) => {
                if !visiting.insert(*id) {
                    return None;
                }
                let bad = if let Some(s) = self.hir.structs.get(id) {
                    s.fields.iter().find_map(|f| {
                        let fty = self.lower_hir_type(&f.ty);
                        self.find_non_world_path(&fty, &format!("{path}.{}", f.name), visiting)
                    })
                } else if let Some(e) = self.hir.enums.get(id) {
                    e.variants.iter().find_map(|v| match &v.kind {
                        HirVariantKind::Unit => None,
                        HirVariantKind::Tuple(ts) => ts.iter().enumerate().find_map(|(i, t)| {
                            let fty = self.lower_hir_type(t);
                            self.find_non_world_path(&fty, &format!("{path}.{}.{i}", v.name), visiting)
                        }),
                        HirVariantKind::Struct(fs) => fs.iter().find_map(|f| {
                            let fty = self.lower_hir_type(&f.ty);
                            self.find_non_world_path(&fty, &format!("{path}.{}.{}", v.name, f.name), visiting)
                        }),
                    })
                } else {
                    None
                };
                visiting.remove(id);
                bad
            }
            _ => None,
        }
    }

}
