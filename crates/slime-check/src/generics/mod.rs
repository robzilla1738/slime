use super::*;

/// Resolves declared types, including alias arguments, before concrete substitution.
pub fn resolve_hir_type(hir: &HirModule, hty: &HirType) -> Ty {
    if let Some(carg) = hir.const_generic_args.get(&hty.id) {
        return match carg {
            HirConstArg::Literal(n) => Ty::ConstVal(*n),
            HirConstArg::Param(idx, name) => Ty::TypeParam(*idx, name.clone()),
        };
    }
    if !matches!(hty.kind, HirTypeKind::Array { .. }) {
        if let Some(expr) = hir.array_const_exprs.get(&hty.id) {
            return Ty::ConstExpr(Box::new(expr.clone()));
        }
    }
    match &hty.kind {
        HirTypeKind::Named { res, args, .. } => {
            let mut lowered_args: Vec<Ty> = args.iter().map(|a| resolve_hir_type(hir, a)).collect();
            match res {
                Resolution::Def(def_id) => {
                    if let Some(alias) = hir.type_aliases.get(def_id) {
                        if let Some(target) = &alias.target {
                            return subst_ty(&resolve_hir_type(hir, target), &lowered_args);
                        }
                    }
                    let generics = hir
                        .structs
                        .get(def_id)
                        .map(|s| s.generics.as_slice())
                        .or_else(|| hir.enums.get(def_id).map(|e| e.generics.as_slice()));
                    if let Some(gps) = generics {
                        if lowered_args.len() < gps.len() {
                            for gp in &gps[lowered_args.len()..] {
                                if let Some(def_ty) = &gp.default_ty {
                                    let resolved = subst_ty(&resolve_hir_type(hir, def_ty), &lowered_args);
                                    lowered_args.push(resolved);
                                } else if let Some(def_c) = &gp.default_const {
                                    if let Ok(Some(n)) = def_c.eval(&|idx| match lowered_args.get(idx as usize) {
                                        Some(Ty::ConstVal(k)) => Some(*k),
                                        _ => None,
                                    }) {
                                        lowered_args.push(Ty::ConstVal(n));
                                    }
                                }
                            }
                        }
                    }
                    Ty::Named(*def_id, lowered_args)
                }
                Resolution::TypeParam(idx, name) => Ty::TypeParam(*idx, name.clone()),
                Resolution::SelfType(Some(def_id)) => self_type_for_def(hir, *def_id),
                Resolution::Builtin(b) => {
                    if *b == BuiltinSym::Columns && args.len() > 1 {
                        let elem = resolve_hir_type(hir, &args[0]);
                        let fields = args[1..]
                            .iter()
                            .filter_map(|a| match &a.kind {
                                HirTypeKind::Named { name, args, .. } if args.is_empty() => {
                                    Some(name.clone())
                                }
                                _ => None,
                            })
                            .collect();
                        Ty::ColumnsView {
                            elem: Box::new(elem),
                            fields,
                        }
                    } else if *b == BuiltinSym::Box && lowered_args.len() == 1 {
                        match &lowered_args[0] {
                            Ty::DynTrait(tid) => Ty::BoxDyn(*tid),
                            Ty::Named(id, _) if hir.traits.contains_key(id) => Ty::BoxDyn(*id),
                            other => Ty::Box(Box::new(other.clone())),
                        }
                    } else if let Some(ty) = Ty::from_builtin(*b, lowered_args) {
                        ty
                    } else if let Some(cap) = b.capability_name() {
                        Ty::Capability(cap.to_owned())
                    } else {
                        Ty::Error
                    }
                }
                _ => Ty::Error,
            }
        }
        HirTypeKind::Tuple(elems) if elems.is_empty() => Ty::Unit,
        HirTypeKind::Tuple(elems) => {
            Ty::Tuple(elems.iter().map(|e| resolve_hir_type(hir, e)).collect())
        }
        HirTypeKind::Array { elem, len } => {
            let arr_len = if let Some((idx, name)) = hir.array_const_params.get(&hty.id) {
                Some(ConstLen::Param(*idx, name.clone()))
            } else if let Some(expr) = hir.array_const_exprs.get(&hty.id) {
                Some(ConstLen::Expr(Box::new(expr.clone())))
            } else {
                len.map(ConstLen::Value)
            };
            Ty::Array(Box::new(resolve_hir_type(hir, elem)), arr_len)
        }
        HirTypeKind::Slice(elem) => Ty::Slice(Box::new(resolve_hir_type(hir, elem))),
        HirTypeKind::Fn { params, ret, needs } => Ty::Fn {
            params: params
                .iter()
                .map(|(m, t)| (*m, resolve_hir_type(hir, t)))
                .collect(),
            ret: Box::new(resolve_hir_type(hir, ret)),
            needs: needs.clone(),
        },
        HirTypeKind::Infer | HirTypeKind::Error => Ty::Error,
    }
}

pub(crate) fn self_type_for_def(hir: &HirModule, def_id: DefId) -> Ty {
    let gparams = if let Some(s) = hir.structs.get(&def_id) {
        &s.generics[..]
    } else if let Some(e) = hir.enums.get(&def_id) {
        &e.generics[..]
    } else {
        &[]
    };
    let args = gparams
        .iter()
        .map(|g| Ty::TypeParam(g.index, g.name.clone()))
        .collect();
    Ty::Named(def_id, args)
}


impl Checker<'_> {
    pub(crate) fn resolve_generic_bounds(&self, f: &HirFn) -> Vec<Vec<traits::ResolvedBound>> {
        f.generics
            .iter()
            .map(|gp| {
                gp.bounds
                    .iter()
                    .enumerate()
                    .map(|(i, bname)| {
                        let tid = gp
                            .bound_ids
                            .get(i)
                            .copied()
                            .flatten()
                            .filter(|id| self.hir.traits.contains_key(id))
                            .or_else(|| {
                                self.hir
                                    .symbols
                                    .get(bname)
                                    .copied()
                                    .filter(|id| self.hir.traits.contains_key(id))
                            });
                        traits::ResolvedBound {
                            id: tid,
                            name: bname.clone(),
                            span: gp.span,
                            args: gp.bound_args[i].iter().map(|t| resolve_hir_type(self.hir, t)).collect(),
                        }
                    })
                    .collect()
            })
            .collect()
    }

    pub(crate) fn check_forall_param_ty(
        &mut self,
        ty: &Ty,
        span: Span,
        visited: &mut HashSet<DefId>,
    ) -> bool {
        let resolved = self.tctx.resolve(ty);
        match resolved {
            Ty::Unit
            | Ty::Bool
            | Ty::Int(_)
            | Ty::Float(_)
            | Ty::String => true,
            Ty::VecList(elem) => self.check_forall_param_ty(&elem, span, visited),
            Ty::Array(elem, Some(_)) => self.check_forall_param_ty(&elem, span, visited),
            Ty::Named(def_id, args) if args.is_empty() => {
                if !visited.insert(def_id) {
                    self.diagnostics.push(
                        Diagnostic::error("recursive type is not supported in `forall` property test parameters")
                            .with_code("E0332")
                            .with_primary(span, "unsupported recursive `forall` parameter type"),
                    );
                    return false;
                }
                let ok = if let Some(s) = self.hir.structs.get(&def_id) {
                    if s.attrs.is_linear {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@linear` struct `{}` is not supported in `forall` property test parameters",
                                s.name
                            ))
                            .with_code("E0332")
                            .with_primary(span, "unsupported `forall` parameter type"),
                        );
                        false
                    } else {
                        let field_tys: Vec<Ty> = s
                            .fields
                            .iter()
                            .map(|f| self.lower_hir_type(&f.ty))
                            .collect();
                        field_tys
                            .iter()
                            .all(|ft| self.check_forall_param_ty(ft, span, visited))
                    }
                } else if let Some(e) = self.hir.enums.get(&def_id) {
                    if e.attrs.is_linear {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`@linear` enum `{}` is not supported in `forall` property test parameters",
                                e.name
                            ))
                            .with_code("E0332")
                            .with_primary(span, "unsupported `forall` parameter type"),
                        );
                        false
                    } else {
                        let mut payload_tys = Vec::new();
                        for v in &e.variants {
                            match &v.kind {
                                slime_hir::HirVariantKind::Unit => {}
                                slime_hir::HirVariantKind::Tuple(ts) => {
                                    for t in ts {
                                        payload_tys.push(self.lower_hir_type(t));
                                    }
                                }
                                slime_hir::HirVariantKind::Struct(fs) => {
                                    for f in fs {
                                        payload_tys.push(self.lower_hir_type(&f.ty));
                                    }
                                }
                            }
                        }
                        payload_tys
                            .iter()
                            .all(|pt| self.check_forall_param_ty(pt, span, visited))
                    }
                } else {
                    false
                };
                visited.remove(&def_id);
                ok
            }
            Ty::Error => false,
            other => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "type `{}` is not supported in `forall` property test parameters",
                        other.display(self.hir)
                    ))
                    .with_code("E0332")
                    .with_primary(
                        span,
                        "expected bool, int, float, String, Vec<T>, [T; N], struct, or enum",
                    ),
                );
                false
            }
        }
    }

}


fn subst_const_expr(expr: &slime_hir::ConstLenExpr, args: &[Ty]) -> Box<slime_hir::ConstLenExpr> {
    use slime_hir::ConstLenExpr;
    Box::new(match expr {
        ConstLenExpr::Lit(n) => ConstLenExpr::Lit(*n),
        ConstLenExpr::Param(idx, name) => match args.get(*idx as usize) {
            Some(Ty::ConstVal(k)) => ConstLenExpr::Lit(*k),
            Some(Ty::TypeParam(p, pn)) => ConstLenExpr::Param(*p, pn.clone()),
            _ => ConstLenExpr::Param(*idx, name.clone()),
        },
        ConstLenExpr::Binary { op, lhs, rhs } => ConstLenExpr::Binary {
            op: *op,
            lhs: subst_const_expr(lhs, args),
            rhs: subst_const_expr(rhs, args),
        },
    })
}

/// Substitutes generic type parameters `TypeParam(idx, _)` using `args`.
pub fn subst_ty(ty: &Ty, args: &[Ty]) -> Ty {
    match ty {
        Ty::TypeParam(idx, _) => args.get(*idx as usize).cloned().unwrap_or_else(|| ty.clone()),
        Ty::TypeRef(t) => Ty::TypeRef(Box::new(subst_ty(t, args))),
        Ty::Option(t) => Ty::Option(Box::new(subst_ty(t, args))),
        Ty::Result(t, e) => Ty::Result(Box::new(subst_ty(t, args)), Box::new(subst_ty(e, args))),
        Ty::VecList(t) => Ty::VecList(Box::new(subst_ty(t, args))),
        Ty::Table(t) => Ty::Table(Box::new(subst_ty(t, args))),
        Ty::Columns(t) => Ty::Columns(Box::new(subst_ty(t, args))),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: Box::new(subst_ty(elem, args)),
            fields: fields.clone(),
        },
        Ty::Id(t) => Ty::Id(Box::new(subst_ty(t, args))),
        Ty::Map(k, v) => Ty::Map(Box::new(subst_ty(k, args)), Box::new(subst_ty(v, args))),
        Ty::MapEntry(k, v) => Ty::MapEntry(Box::new(subst_ty(k, args)), Box::new(subst_ty(v, args))),
        Ty::Set(t) => Ty::Set(Box::new(subst_ty(t, args))),
        Ty::Owned(v) => Ty::Owned(Box::new(subst_ty(v, args))),
        Ty::Shared(t) => Ty::Shared(Box::new(subst_ty(t, args))),
        Ty::Weak(t) => Ty::Weak(Box::new(subst_ty(t, args))),
        Ty::Box(t) => Ty::Box(Box::new(subst_ty(t, args))),
        Ty::Ptr(t) => Ty::Ptr(Box::new(subst_ty(t, args))),
        Ty::MutPtr(t) => Ty::MutPtr(Box::new(subst_ty(t, args))),
        Ty::Secret(t) => Ty::Secret(Box::new(subst_ty(t, args))),
        Ty::Wrapping(t) => Ty::Wrapping(Box::new(subst_ty(t, args))),
        Ty::Saturating(t) => Ty::Saturating(Box::new(subst_ty(t, args))),
        Ty::Chan(t) => Ty::Chan(Box::new(subst_ty(t, args))),
        Ty::RecvState(t) => Ty::RecvState(Box::new(subst_ty(t, args))),
        Ty::SendOwnedResult(t) => Ty::SendOwnedResult(Box::new(subst_ty(t, args))),
        Ty::RecvWaitResult(t) => Ty::RecvWaitResult(Box::new(subst_ty(t, args))),
        Ty::SendWaitResult(t) => Ty::SendWaitResult(Box::new(subst_ty(t, args))),
        Ty::WaitEvent(t) => Ty::WaitEvent(Box::new(subst_ty(t, args))),
        Ty::Lock(t) => Ty::Lock(Box::new(subst_ty(t, args))),
        Ty::OnceLock(t) => Ty::OnceLock(Box::new(subst_ty(t, args))),
        Ty::Iter(e) => Ty::Iter(Box::new(subst_ty(e, args))),
        Ty::Closure { kind, params, ret, needs } => Ty::Closure {
            kind: *kind,
            params: params.iter().map(|(m, t)| (*m, subst_ty(t, args))).collect(),
            ret: Box::new(subst_ty(ret, args)),
            needs: needs.clone(),
        },
        Ty::Tape(i) => Ty::Tape(Box::new(subst_ty(i, args))),
        Ty::Run(w, i) => Ty::Run(Box::new(subst_ty(w, args)), Box::new(subst_ty(i, args))),
        Ty::Branch(w, i, p) => Ty::Branch(
            Box::new(subst_ty(w, args)),
            Box::new(subst_ty(i, args)),
            Box::new(subst_ty(p, args)),
        ),
        Ty::DiffWitness(t) => Ty::DiffWitness(Box::new(subst_ty(t, args))),
        Ty::Array(t, n) => {
            let len = match n {
                Some(ConstLen::Param(idx, _)) => match args.get(*idx as usize) {
                    Some(Ty::ConstVal(k)) => Some(ConstLen::Value(*k)),
                    Some(Ty::Infer(v)) => Some(ConstLen::Infer(*v)),
                    Some(Ty::TypeParam(p, pn)) => Some(ConstLen::Param(*p, pn.clone())),
                    Some(Ty::Error) => None,
                    _ => n.clone(),
                },
                Some(ConstLen::Expr(expr)) => {
                    let substituted = subst_const_expr(expr, args);
                    match slime_hir::normalize_const_len(&substituted) {
                        Ok(slime_hir::ConstLenExpr::Lit(k)) => Some(ConstLen::Value(k)),
                        Ok(slime_hir::ConstLenExpr::Param(p, pn)) => match args.get(p as usize) {
                            Some(Ty::ConstVal(k)) => Some(ConstLen::Value(*k)),
                            Some(Ty::Infer(v)) => Some(ConstLen::Infer(*v)),
                            Some(Ty::TypeParam(tp, tpn)) => Some(ConstLen::Param(*tp, tpn.clone())),
                            _ => Some(ConstLen::Param(p, pn)),
                        },
                        Ok(norm) => Some(ConstLen::Expr(Box::new(norm))),
                        Err(_) => Some(ConstLen::Expr(substituted)),
                    }
                }
                other => other.clone(),
            };
            Ty::Array(Box::new(subst_ty(t, args)), len)
        }
        Ty::Slice(t) => Ty::Slice(Box::new(subst_ty(t, args))),
        Ty::View(t) => Ty::View(Box::new(subst_ty(t, args))),
        Ty::MutView(t) => Ty::MutView(Box::new(subst_ty(t, args))),
        Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| subst_ty(t, args)).collect()),
        Ty::ConstExpr(expr) => {
            let substituted = subst_const_expr(expr, args);
            match slime_hir::normalize_const_len(&substituted) {
                Ok(slime_hir::ConstLenExpr::Lit(k)) => Ty::ConstVal(k),
                Ok(slime_hir::ConstLenExpr::Param(p, pn)) => args
                    .get(p as usize)
                    .cloned()
                    .unwrap_or(Ty::TypeParam(p, pn)),
                Ok(norm) => Ty::ConstExpr(Box::new(norm)),
                Err(_) => Ty::ConstExpr(substituted),
            }
        }
        Ty::Range(t) => Ty::Range(Box::new(subst_ty(t, args))),
        Ty::Named(id, inner) => Ty::Named(*id, inner.iter().map(|t| subst_ty(t, args)).collect()),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params.iter().map(|(m, t)| (*m, subst_ty(t, args))).collect(),
            ret: Box::new(subst_ty(ret, args)),
            needs: needs.clone(),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests;
