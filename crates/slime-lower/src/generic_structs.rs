//! Monomorphize records and enums by semantic arguments before erasing integer widths.
use super::*;
use slime_check::{resolve_hir_type, ty::subst_ty};

impl MirLowerCtx<'_> {
    pub(super) fn specialize_struct(&mut self, did: DefId, args: &[Ty]) -> Type {
        let args: Vec<_> = args
            .iter()
            .map(|ty| subst_ty(ty, &self.type_args))
            .collect();
        let key = (did, args.clone());
        if let Some(&sid) = self.struct_instances.get(&key) {
            return Type::Struct(sid);
        }
        let Some(record) = self.hir.structs.get(&did) else {
            return Type::Unit;
        };
        if args.len() != record.generics.len()
            || args
                .iter()
                .any(|t| matches!(t, Ty::TypeParam(..) | Ty::Infer(_) | Ty::Error))
        {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "missing concrete type arguments for `{}`",
                    record.name
                ))
                .with_code("E0323")
                .with_primary(record.span, "cannot determine field layout"),
            );
            return Type::Unit;
        }
        let sid = self.module.add_struct(StructDef {
            id: StructId(0),
            name: format!("__{}_instance_{}", record.name, self.struct_instances.len()),
            fields: Vec::new(),
            is_copy: record.attrs.is_copy || record.attrs.is_params,
            is_world: record.attrs.is_world,
            span: Self::mir_span(record.span),
        });
        self.struct_instances.insert(key, sid);
        if record.attrs.is_linear {
            self.module.linear_structs.insert(sid);
        }
        if record.is_view {
            self.module.view_structs.insert(sid);
        }
        let mut fields = Vec::with_capacity(record.fields.len());
        let mut indices = HashMap::new();
        for (idx, field) in record.fields.iter().enumerate() {
            let ty = subst_ty(&resolve_hir_type(self.hir, &field.ty), &args);
            let storage = match &ty {
                Ty::Array(elem, _) => elem.as_ref(),
                other => other,
            };
            if let Some(bits) = narrow_width(Some(storage)) {
                self.module.narrow_fields.insert((sid, idx), bits);
            }
            indices.insert(field.name.clone(), idx);
            fields.push(FieldDef {
                name: field.name.clone(),
                ty: self.lower_checked_ty(&ty),
                span: Self::mir_span(field.span),
                default_value: field
                    .default
                    .as_ref()
                    .and_then(|e| self.eval_const_value(e)),
            });
        }
        self.struct_fields.insert(sid, indices);
        self.module.structs[sid.index()].fields = fields;
        self.maybe_register_generic_drop(did, &args, Some(sid), None);
        Type::Struct(sid)
    }

    pub(super) fn enum_instance(&mut self, did: DefId, args: &[Ty]) -> Option<EnumId> {
        if let Some(&eid) = self.enum_map.get(&did) {
            return Some(eid);
        }
        let decl = self.hir.enums.get(&did)?;
        let args: Vec<_> = args
            .iter()
            .map(|ty| subst_ty(ty, &self.type_args))
            .collect();
        let key = (did, args.clone());
        if let Some(&eid) = self.enum_instances.get(&key) {
            return Some(eid);
        }
        if args.len() != decl.generics.len()
            || args
                .iter()
                .any(|ty| matches!(ty, Ty::TypeParam(..) | Ty::Infer(_) | Ty::Error))
        {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "missing concrete type arguments for `{}`",
                    decl.name
                ))
                .with_code("E0323")
                .with_primary(decl.span, "cannot determine variant layout"),
            );
            return None;
        }
        // Reserve the identity before descending through payloads. Indirect
        // recursive references must resolve to this same concrete type.
        let eid = self.module.add_enum(EnumDef {
            id: EnumId(0),
            name: format!("__{}_instance_{}", decl.name, self.enum_instances.len()),
            variants: Vec::new(),
            is_copy: decl.attrs.is_copy,
            span: Self::mir_span(decl.span),
        });
        self.enum_instances.insert(key, eid);
        if decl.attrs.is_linear {
            self.module.linear_enums.insert(eid);
        }
        self.fill_enum(did, eid, &args);
        self.maybe_register_generic_drop(did, &args, None, Some(eid));
        Some(eid)
    }

    pub(super) fn fill_enum(&mut self, did: DefId, eid: EnumId, args: &[Ty]) {
        let hir = self.hir;
        let mut variants = Vec::new();
        for (index, variant) in hir.enums[&did].variants.iter().enumerate() {
            let mut lower = |ty: &HirType| {
                if args.is_empty() {
                    self.lower_hir_type(ty)
                } else {
                    self.lower_checked_ty(&subst_ty(&resolve_hir_type(hir, ty), args))
                }
            };
            let payload = match &variant.kind {
                HirVariantKind::Unit => Vec::new(),
                HirVariantKind::Tuple(fields) => fields.iter().map(lower).collect(),
                HirVariantKind::Struct(fields) => {
                    let indices = fields
                        .iter()
                        .enumerate()
                        .map(|(i, field)| (field.name.clone(), i))
                        .collect();
                    let types = fields.iter().map(|field| lower(&field.ty)).collect();
                    self.enum_variant_fields
                        .insert((eid, index as u32), indices);
                    types
                }
            };
            variants.push(VariantDef {
                name: variant.name.clone(),
                payload,
                span: Self::mir_span(variant.span),
            });
        }
        self.module.enums[eid.index()].variants = variants;
    }

    fn maybe_register_generic_drop(
        &mut self,
        did: DefId,
        args: &[Ty],
        sid: Option<StructId>,
        eid: Option<EnumId>,
    ) {
        if args.is_empty() {
            return;
        }
        if sid.is_some_and(|s| self.module.user_drops.struct_drops.contains_key(&s))
            || eid.is_some_and(|e| self.module.user_drops.enum_drops.contains_key(&e))
        {
            return;
        }
        let drop_did = self.hir.impls.iter().find_map(|imp| {
            let tid = imp.trait_id?;
            let tr = self.hir.traits.get(&tid)?;
            if !slime_syntax::cleanup::is_drop_trait_name(&tr.name) {
                return None;
            }
            let target_did = match &imp.target.kind {
                HirTypeKind::Named {
                    res: Resolution::Def(t),
                    ..
                } => *t,
                _ => return None,
            };
            if target_did != did {
                return None;
            }
            imp.methods
                .iter()
                .copied()
                .find(|mid| self.hir.fns.get(mid).is_some_and(|f| f.name == "drop"))
        });
        let Some(drop_did) = drop_did else { return };
        let Some(hfn) = self.hir.fns.get(&drop_did).cloned() else { return };
        let Some(target_ty) = sid.map(Type::Struct).or_else(|| eid.map(Type::Enum)) else { return };
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(target_ty),
        };
        let fid = self.monomorphize_fn(&hfn, &[ref_ty], Type::Unit, &[], args.to_vec(), false);
        if let Some(s) = sid {
            self.module.user_drops.struct_drops.insert(s, fid);
        } else if let Some(e) = eid {
            self.module.user_drops.enum_drops.insert(e, fid);
        }
    }
}
