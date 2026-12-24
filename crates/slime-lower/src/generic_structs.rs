//! Monomorphize records by semantic arguments before erasing integer widths.
use super::*;
use slime_check::{resolve_hir_type, ty::subst_ty};

impl MirLowerCtx<'_> {
    pub(super) fn specialize_struct(&mut self, did: DefId, args: &[Ty]) -> Type {
        let args: Vec<_> = args.iter().map(|ty| subst_ty(ty, &self.type_args)).collect();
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
        Type::Struct(sid)
    }
}
