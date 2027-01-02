//! Field-wise derives are restricted to values with a known ownership model.
use super::*;

/// Check all arms, including those not instantiated by the current program.
/// Walking through containers prevents an opaque resource or a recursive
/// definition from reaching the structural MIR generator.
fn check_shape(
    hir: &HirModule,
    ty: &Ty,
    derive: &str,
    stack: &mut HashSet<DefId>,
    bounds: Option<&traits::coherence::ActiveBounds>,
    require_derive: bool,
) -> Result<(), Ty> {
    let mut child = |t: &Ty| check_shape(hir, t, derive, stack, bounds, require_derive);
    match ty {
        Ty::String => Ok(()),
        // A declaration is checked again at use with its concrete arguments.
        Ty::TypeParam(..) if bounds.is_none() => Ok(()),
        Ty::TypeParam(index, _) if derive == "Clone" && bounds
            .and_then(|active| active.get(index))
            .is_some_and(|required| required.iter().any(|(id, name, _)|
                id.is_none() && matches!(name.as_str(), "Clone" | "Copy" | "Ord")
            )) => Ok(()),
        Ty::VecList(t) | Ty::Option(t) => child(t),
        Ty::Result(t, e) => child(t).and_then(|()| child(e)),
        Ty::Tuple(items) => items.iter().try_for_each(child),
        Ty::Named(id, args) if !ty.is_copy(hir) => {
            let def = hir.def(*id).ok_or_else(|| ty.clone())?;
            if def.attrs.is_linear
                || (require_derive && !def.attrs.derives.iter().any(|d| d == derive))
                || !stack.insert(*id)
            {
                return Err(ty.clone());
            }
            let mut field = |t: &HirType| {
                let ty = subst_ty(&resolve_hir_type(hir, t), args);
                check_shape(hir, &ty, derive, stack, bounds, require_derive)
            };
            let result = if let Some(s) = hir.structs.get(id) {
                s.fields.iter().try_for_each(|f| field(&f.ty))
            } else if let Some(e) = hir.enums.get(id) {
                e.variants.iter().try_for_each(|v| match &v.kind {
                    HirVariantKind::Unit => Ok(()),
                    HirVariantKind::Tuple(items) => items.iter().try_for_each(&mut field),
                    HirVariantKind::Struct(items) => items.iter().try_for_each(|f| field(&f.ty)),
                })
            } else {
                Err(ty.clone())
            };
            stack.remove(id);
            result
        }
        _ if ty.is_copy(hir) => Ok(()),
        _ => Err(ty.clone()),
    }
}

pub(super) fn supports_partial_eq(hir: &HirModule, ty: &Ty) -> bool {
    check_shape(hir, ty, "PartialEq", &mut HashSet::new(), None, true).is_ok()
}

pub(super) fn supports_clone(
    hir: &HirModule,
    ty: &Ty,
    bounds: &traits::coherence::ActiveBounds,
) -> bool {
    check_shape(hir, ty, "Clone", &mut HashSet::new(), Some(bounds), true).is_ok()
}

impl Checker<'_> {
    pub(super) fn validate_derives(&mut self, id: DefId) {
        let Some(def) = self.hir.def(id) else { return };
        for name in &def.attrs.derives {
            if !matches!(name.as_str(), "Clone" | "PartialEq") {
                continue;
            }
            if let Err(bad) = check_shape(
                self.hir,
                &Ty::Named(id, vec![]),
                name,
                &mut HashSet::new(),
                None,
                true,
            ) {
                self.diagnostics.push(
                    Diagnostic::error(format!("cannot derive {name} for `{}`", def.name))
                        .with_code("E0208")
                        .with_primary(def.span, format!("unsupported or recursive field of type `{}`", bad.display(self.hir)))
                        .with_help(format!("use copyable fields, String, Vec, tuples, Option, Result, or nested types deriving {name}")),
                );
            }
        }
    }

    pub(super) fn derived_clone(&mut self, ty: &Ty, span: Span) -> Option<Ty> {
        let ty = match ty {
            Ty::View(t) | Ty::MutView(t) => t.as_ref(),
            t => t,
        };
        let in_std = self
            .current_fn_id
            .and_then(|id| self.hir.fns.get(&id))
            .is_some_and(|f| f.from_std);
        match ty {
            Ty::VecList(_) | Ty::String | Ty::Option(_) | Ty::Result(..) | Ty::Tuple(_) => {}
            Ty::TypeParam(..) if supports_clone(self.hir, ty, &self.active_type_param_bounds) => {}
            Ty::Named(id, _)
                if in_std
                    || self
                        .hir
                        .def(*id)?
                        .attrs
                        .derives
                        .iter()
                        .any(|d| d == "Clone") => {}
            _ => return None,
        }
        let ty = self.tctx.zonk(ty, true);
        if let Err(bad) = check_shape(self.hir, &ty, "Clone", &mut HashSet::new(), Some(&self.active_type_param_bounds), !in_std) {
            self.diagnostics.push(
                Diagnostic::error(format!("cannot clone `{}`", ty.display(self.hir)))
                    .with_code("E0310")
                    .with_primary(
                        span,
                        format!("type `{}` does not support Clone", bad.display(self.hir)),
                    ),
            );
            return Some(Ty::Error);
        }
        Some(ty)
    }
}
