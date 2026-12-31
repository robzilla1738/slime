use super::*;

/// Compact return-loan bitmasks for a function signature (bit `i` = parameter `i`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ReturnLoanInfo {
    /// Parameters from which the returned value may hold a shared loan (`str`, `[T]`, `view T`).
    pub shared_mask: u64,
    /// Parameters from which the returned value may hold an exclusive mutable loan (`mut T`).
    pub mut_mask: u64,
}

impl ReturnLoanInfo {
    /// Bitmask of all borrowed parameters (shared or mutable).
    #[inline]
    pub const fn param_mask(self) -> u64 {
        self.shared_mask | self.mut_mask
    }

    /// True if the return value borrows no parameter.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.param_mask() == 0
    }

    /// True if parameter `idx` may be borrowed (shared or mutable) by the return value.
    #[inline]
    pub const fn borrows_param(self, idx: usize) -> bool {
        idx < 64 && ((self.param_mask() >> idx) & 1) != 0
    }

    /// True if parameter `idx` may be borrowed mutably by the return value.
    #[inline]
    pub const fn borrows_mut(self, idx: usize) -> bool {
        idx < 64 && ((self.mut_mask >> idx) & 1) != 0
    }

    /// Parameter names referenced by this loan mask in declaration order.
    pub fn param_names(self, params: &[HirParam]) -> Vec<&str> {
        params
            .iter()
            .enumerate()
            .filter(|(i, _)| self.borrows_param(*i))
            .map(|(_, p)| p.name.as_str())
            .collect()
    }
}

/// Map each call argument to the signature parameter slot it supplies.
/// Labeled arguments select parameters by name; unlabeled arguments fill
/// parameter positions in order, matching `check_call_against_sig`.
pub(crate) fn call_arg_param_indices(
    sig: &FnSigInfo,
    skip_self: bool,
    args: &[HirCallArg],
) -> Vec<(usize, usize)> {
    let offset = usize::from(skip_self && !sig.params.is_empty());
    let params = &sig.params[offset..];
    let mut position = 0usize;
    let mut slots = Vec::new();
    for (arg_index, arg) in args.iter().enumerate() {
        let slot = if let Some(label) = &arg.label {
            params.iter().position(|(name, ..)| name == label)
        } else {
            let slot = position;
            position += 1;
            Some(slot)
        };
        if let Some(local) = slot.filter(|&i| i < params.len()) {
            slots.push((arg_index, offset + local));
        }
    }
    slots
}

/// Computes the [`ReturnLoanInfo`] bitmasks for `f` from HIR alone (shared by `slime-check`
/// and `slime-pkg`'s `.slime.iface.json` emitter).
pub fn infer_fn_return_loans(hir: &slime_hir::HirModule, f: &HirFn) -> ReturnLoanInfo {
    let mut diags = Vec::new();
    let ret_ty = f
        .ret
        .as_ref()
        .map(|t| resolve_hir_type(hir, t))
        .unwrap_or(Ty::Unit);
    resolve_return_loans(hir, f, &ret_ty, &mut diags, false)
}

/// True when `ty` is or contains any borrowed view (`str`, `[T]`, `view T`, `mut T`, `columns` view,
/// or a `view struct`). `Owned<V>` owns its backing storage and returns `false`.
pub(crate) fn contains_return_view_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_return_view_inner(Some(hir), ty, &mut visiting)
}

pub(crate) fn contains_return_view(ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_return_view_inner(None, ty, &mut visiting)
}

pub(crate) fn contains_return_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::ColumnsView { .. } | Ty::MapEntry(..) | Ty::DynTrait(_) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Weak(_) | Ty::Box(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Wrapping(_) | Ty::Saturating(_) | Ty::Decimal | Ty::BigInt | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_return_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(h) = hir {
                if let Some(s) = h.structs.get(id) {
                    if s.is_view {
                        return true;
                    }
                    if visiting.insert(*id) {
                        let any = s.fields.iter().any(|f| {
                            let mut fty = resolve_hir_type(h, &f.ty);
                            if !fields.is_empty() {
                                fty = subst_ty(&fty, fields);
                            }
                            contains_return_view_inner(Some(h), &fty, visiting)
                        });
                        visiting.remove(id);
                        if any {
                            return true;
                        }
                    }
                }
                if let Some(e) = h.enums.get(id) {
                    if visiting.insert(*id) {
                        let any = e.variants.iter().any(|v| match &v.kind {
                            slime_hir::HirVariantKind::Unit => false,
                            slime_hir::HirVariantKind::Tuple(tys) => tys.iter().any(|t| {
                                let mut fty = resolve_hir_type(h, t);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                contains_return_view_inner(Some(h), &fty, visiting)
                            }),
                            slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                                let mut fty = resolve_hir_type(h, &f.ty);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                contains_return_view_inner(Some(h), &fty, visiting)
                            }),
                        });
                        visiting.remove(id);
                        if any {
                            return true;
                        }
                    }
                }
            }
            fields.iter().any(|f| contains_return_view_inner(hir, f, visiting))
        }
        Ty::Array(t, _)
        | Ty::Option(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t) => contains_return_view_inner(hir, t, visiting),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_return_view_inner(hir, a, visiting)
                || contains_return_view_inner(hir, b, visiting)
        }
        _ => false,
    }
}

/// True when `ty` is or contains an exclusive mutable view (`mut T`).
pub(crate) fn contains_mut_view_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_mut_view_inner(Some(hir), ty, &mut visiting)
}

pub(crate) fn contains_mut_view(ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_mut_view_inner(None, ty, &mut visiting)
}

pub(crate) fn contains_mut_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::MutView(_) | Ty::MapEntry(..) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Weak(_) | Ty::Box(_) | Ty::DynTrait(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Wrapping(_) | Ty::Saturating(_) | Ty::Decimal | Ty::BigInt | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_mut_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(h) = hir {
                if let Some(s) = h.structs.get(id) {
                    if visiting.insert(*id) {
                        let any = s.fields.iter().any(|f| {
                            let mut fty = resolve_hir_type(h, &f.ty);
                            if !fields.is_empty() {
                                fty = subst_ty(&fty, fields);
                            }
                            contains_mut_view_inner(Some(h), &fty, visiting)
                        });
                        visiting.remove(id);
                        if any {
                            return true;
                        }
                    }
                }
                if let Some(e) = h.enums.get(id) {
                    if visiting.insert(*id) {
                        let any = e.variants.iter().any(|v| match &v.kind {
                            slime_hir::HirVariantKind::Unit => false,
                            slime_hir::HirVariantKind::Tuple(tys) => tys.iter().any(|t| {
                                let mut fty = resolve_hir_type(h, t);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                contains_mut_view_inner(Some(h), &fty, visiting)
                            }),
                            slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                                let mut fty = resolve_hir_type(h, &f.ty);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                contains_mut_view_inner(Some(h), &fty, visiting)
                            }),
                        });
                        visiting.remove(id);
                        if any {
                            return true;
                        }
                    }
                }
            }
            fields.iter().any(|f| contains_mut_view_inner(hir, f, visiting))
        }
        Ty::Array(t, _)
        | Ty::Option(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Slice(t)
        | Ty::View(t) => contains_mut_view_inner(hir, t, visiting),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_mut_view_inner(hir, a, visiting)
                || contains_mut_view_inner(hir, b, visiting)
        }
        _ => false,
    }
}

/// True when values of `ty` have storage slots that can keep borrowed views.
/// Strings store bytes, not descriptors, so `String` and owned values do not.
pub(crate) fn type_stores_view_loans(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    type_stores_view_loans_inner(hir, ty, &mut visiting)
}

fn type_stores_view_loans_inner(
    hir: &slime_hir::HirModule,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::View(inner) | Ty::MutView(inner) => type_stores_view_loans_inner(hir, inner, visiting),
        Ty::VecList(elem) | Ty::Set(elem) | Ty::Table(elem) | Ty::Columns(elem) => {
            contains_return_view_in(hir, elem)
        }
        Ty::Map(k, v) | Ty::MapEntry(k, v) => {
            contains_return_view_in(hir, k) || contains_return_view_in(hir, v)
        }
        Ty::Array(elem, _) => contains_return_view_in(hir, elem),
        Ty::Tuple(fields) => fields.iter().any(|f| contains_return_view_in(hir, f)),
        Ty::Option(inner) | Ty::RecvState(inner) | Ty::SendOwnedResult(inner)
        | Ty::RecvWaitResult(inner) | Ty::SendWaitResult(inner) | Ty::WaitEvent(inner) => {
            contains_return_view_in(hir, inner)
        }
        Ty::Result(a, b) => contains_return_view_in(hir, a) || contains_return_view_in(hir, b),
        Ty::Named(id, args) => {
            if !visiting.insert(*id) {
                return false;
            }
            let stores = hir.structs.get(id).is_some_and(|s| {
                s.fields.iter().any(|f| {
                    let mut fty = resolve_hir_type(hir, &f.ty);
                    if !args.is_empty() {
                        fty = subst_ty(&fty, args);
                    }
                    contains_return_view_in(hir, &fty)
                })
            }) || hir.enums.get(id).is_some_and(|e| {
                e.variants.iter().any(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => false,
                    slime_hir::HirVariantKind::Tuple(tys) => tys.iter().any(|t| {
                        let mut fty = resolve_hir_type(hir, t);
                        if !args.is_empty() {
                            fty = subst_ty(&fty, args);
                        }
                        contains_return_view_in(hir, &fty)
                    }),
                    slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                        let mut fty = resolve_hir_type(hir, &f.ty);
                        if !args.is_empty() {
                            fty = subst_ty(&fty, args);
                        }
                        contains_return_view_in(hir, &fty)
                    }),
                })
            });
            visiting.remove(id);
            stores
        }
        _ => false,
    }
}

fn collect_type_params(ty: &Ty, out: &mut HashSet<u32>) {
    match ty {
        Ty::TypeParam(idx, _) => {
            out.insert(*idx);
        }
        Ty::Tuple(ts) | Ty::Named(_, ts) => {
            for t in ts {
                collect_type_params(t, out);
            }
        }
        Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
            for (_, p) in params {
                collect_type_params(p, out);
            }
            collect_type_params(ret, out);
        }
        Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::View(t)
        | Ty::MutView(t)
        | Ty::TypeRef(t)
        | Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Iter(t)
        | Ty::Ptr(t)
        | Ty::MutPtr(t)
        | Ty::Secret(t)
        | Ty::Chan(t)
        | Ty::Lock(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t) => collect_type_params(t, out),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            collect_type_params(a, out);
            collect_type_params(b, out);
        }
        _ => {}
    }
}

fn ty_has_infer(ty: &Ty) -> bool {
    match ty {
        Ty::Infer(_) => true,
        Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter().any(ty_has_infer),
        Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
            params.iter().any(|(_, p)| ty_has_infer(p)) || ty_has_infer(ret)
        }
        Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::View(t)
        | Ty::MutView(t)
        | Ty::TypeRef(t)
        | Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Iter(t)
        | Ty::Ptr(t)
        | Ty::MutPtr(t)
        | Ty::Secret(t)
        | Ty::Chan(t)
        | Ty::Lock(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t) => ty_has_infer(t),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => ty_has_infer(a) || ty_has_infer(b),
        _ => false,
    }
}

pub(crate) fn generic_ret_borrowed_params(
    hir: &slime_hir::HirModule,
    sig: &FnSigInfo,
    ret_ty: Option<&Ty>,
    expected_ty: Option<&Ty>,
    arg_exprs: &[(usize, &HirExpr)],
    expr_types: &crate::checker::HirIdMap<Ty>,
) -> Vec<usize> {
    if !sig.return_loans.is_empty() {
        return Vec::new();
    }
    let mut ret_params = HashSet::new();
    collect_type_params(&sig.ret, &mut ret_params);
    if ret_params.is_empty() {
        return Vec::new();
    }
    let matching: Vec<usize> = sig
        .params
        .iter()
        .enumerate()
        .filter_map(|(i, (_, _, pty, _, _))| {
            let mut p_params = HashSet::new();
            collect_type_params(pty, &mut p_params);
            (!p_params.is_disjoint(&ret_params)).then_some(i)
        })
        .collect();
    if matching.is_empty() {
        return Vec::new();
    }
    let effective_ret = ret_ty.filter(|t| !ty_has_infer(t)).or(expected_ty);
    if effective_ret.is_some_and(|t| contains_return_view_in(hir, t)) {
        return matching;
    }
    if effective_ret.map_or(true, ty_has_infer)
        && arg_exprs.iter().any(|(pidx, expr)| {
            matching.contains(pidx)
                && expr_types
                    .get(&expr.id)
                    .is_some_and(|t| contains_return_view_in(hir, t))
        })
    {
        return matching;
    }
    Vec::new()
}

/// The place expression without following call receivers.
pub(crate) fn place_path_from_expr(expr: &HirExpr) -> Option<PlacePath> {
    match &expr.kind {
        HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } if segments.len() == 1 => Some(PlacePath::local(*lid)),
        HirExprKind::Field { base, field, .. } => {
            let mut place = place_path_from_expr(base)?;
            place.projs.push(PlaceProj::Field(field.clone()));
            Some(place)
        }
        HirExprKind::Index { base, index } => {
            let mut place = place_path_from_expr(base)?;
            place.projs.push(PlaceProj::from_index(index));
            Some(place)
        }
        _ => None,
    }
}

/// True when working through a value of this type mutates another container's
/// storage (named view/mut-view/slice/entry alias, possibly wrapped in Option).
pub(crate) fn type_is_view_alias(ty: &Ty) -> bool {
    match ty {
        Ty::View(_) | Ty::MutView(_) | Ty::Slice(_) | Ty::MapEntry(..) => true,
        Ty::Option(inner) => type_is_view_alias(inner),
        Ty::Result(ok, err) => type_is_view_alias(ok) || type_is_view_alias(err),
        _ => false,
    }
}


pub(crate) fn all_views_are_mut_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    all_views_are_mut_inner(Some(hir), ty, &mut visiting)
}

fn all_views_are_mut_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    let has_view = |t: &Ty| match hir {
        Some(h) => contains_return_view_in(h, t),
        None => contains_return_view(t),
    };
    match ty {
        Ty::MutView(_) | Ty::MapEntry(..) => true,
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::ColumnsView { .. } | Ty::DynTrait(_) => false,
        Ty::Tuple(fields) => fields
            .iter()
            .filter(|t| has_view(t))
            .all(|t| all_views_are_mut_inner(hir, t, visiting)),
        Ty::Named(id, fields) => {
            if let Some(h) = hir {
                if let Some(s) = h.structs.get(id) {
                    if visiting.insert(*id) {
                        let ok = s.fields.iter().all(|f| {
                            let mut fty = resolve_hir_type(h, &f.ty);
                            if !fields.is_empty() {
                                fty = subst_ty(&fty, fields);
                            }
                            !contains_return_view_in(h, &fty)
                                || all_views_are_mut_inner(Some(h), &fty, visiting)
                        });
                        visiting.remove(id);
                        if !ok {
                            return false;
                        }
                    }
                }
                if let Some(e) = h.enums.get(id) {
                    if visiting.insert(*id) {
                        let ok = e.variants.iter().all(|v| match &v.kind {
                            slime_hir::HirVariantKind::Unit => true,
                            slime_hir::HirVariantKind::Tuple(tys) => tys.iter().all(|t| {
                                let mut fty = resolve_hir_type(h, t);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                !contains_return_view_in(h, &fty)
                                    || all_views_are_mut_inner(Some(h), &fty, visiting)
                            }),
                            slime_hir::HirVariantKind::Struct(fs) => fs.iter().all(|f| {
                                let mut fty = resolve_hir_type(h, &f.ty);
                                if !fields.is_empty() {
                                    fty = subst_ty(&fty, fields);
                                }
                                !contains_return_view_in(h, &fty)
                                    || all_views_are_mut_inner(Some(h), &fty, visiting)
                            }),
                        });
                        visiting.remove(id);
                        if !ok {
                            return false;
                        }
                    }
                }
            }
            fields
                .iter()
                .filter(|t| has_view(t))
                .all(|t| all_views_are_mut_inner(hir, t, visiting))
        }
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t) => !has_view(t) || all_views_are_mut_inner(hir, t, visiting),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            (!has_view(a) || all_views_are_mut_inner(hir, a, visiting))
                && (!has_view(b) || all_views_are_mut_inner(hir, b, visiting))
        }
        _ => true,
    }
}

/// True when `ty` contains a non-`str` view (`view T`, `mut T`, `view struct`, or nested view inside
/// `Option`/`Result`/tuples/etc.) handled by the T05 return-loan & escape engine.
pub(crate) fn uses_t05_view_rules_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    contains_return_view_in(hir, ty) && !matches!(ty, Ty::Str | Ty::Slice(_))
}

pub(crate) fn param_ty(hir: &slime_hir::HirModule, f: &HirFn, p: &HirParam) -> Ty {
    if let Some(t) = &p.ty {
        resolve_hir_type(hir, t)
    } else if p.is_self {
        f.owner
            .map(|id| {
                let gparams = hir
                    .structs
                    .get(&id)
                    .map(|s| s.generics.as_slice())
                    .or_else(|| hir.enums.get(&id).map(|e| e.generics.as_slice()))
                    .unwrap_or(&[]);
                Ty::Named(
                    id,
                    gparams
                        .iter()
                        .map(|g| Ty::TypeParam(g.index, g.name.clone()))
                        .collect(),
                )
            })
            .unwrap_or(Ty::Error)
    } else {
        Ty::Error
    }
}

pub(crate) fn is_param_borrowable(hir: &slime_hir::HirModule, ty: &Ty, mode: ParamMode) -> bool {
    if mode == ParamMode::Take {
        return false;
    }
    if mode == ParamMode::Mut || contains_return_view_in(hir, ty) {
        return true;
    }
    !matches!(ty, Ty::Error | Ty::Never) && !ty.is_copy(hir)
}

pub(crate) fn is_param_mut_source(ty: &Ty, mode: ParamMode) -> bool {
    match mode {
        ParamMode::Take => false,
        ParamMode::Mut => !matches!(ty, Ty::View(_)),
        ParamMode::Read => matches!(ty, Ty::MutView(_)),
    }
}

pub(crate) fn set_loan_bit(info: &mut ReturnLoanInfo, idx: usize, mutable: bool) {
    if idx >= 64 {
        return;
    }
    if mutable {
        info.mut_mask |= 1u64 << idx;
    } else {
        info.shared_mask |= 1u64 << idx;
    }
}

fn bind_pat_deps(pat: &HirPattern, deps: &HashSet<LocalId>, env: &mut HashMap<LocalId, HashSet<LocalId>>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            env.insert(*local, deps.clone());
            if let Some(sub) = subpattern {
                bind_pat_deps(sub, deps, env);
            }
        }
        HirPatternKind::Tuple(elems) | HirPatternKind::TupleStruct { fields: elems, .. } => {
            for e in elems {
                bind_pat_deps(e, deps, env);
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            slime_hir::HirEnumPatPayload::Unit => {}
            slime_hir::HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    bind_pat_deps(p, deps, env);
                }
            }
            slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        env.insert(lid, deps.clone());
                    }
                    if let Some(p) = &f.pattern {
                        bind_pat_deps(p, deps, env);
                    }
                }
            }
        },
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(lid) = f.shorthand_local {
                    env.insert(lid, deps.clone());
                }
                if let Some(p) = &f.pattern {
                    bind_pat_deps(p, deps, env);
                }
            }
        }
        _ => {}
    }
}

fn suggest_from_body_params(hir: &slime_hir::HirModule, f: &HirFn) -> HashSet<LocalId> {
    let mut returned = HashSet::new();
    let Some(body) = &f.body else {
        return returned;
    };
    let mut env: HashMap<LocalId, HashSet<LocalId>> = f
        .params
        .iter()
        .map(|p| (p.local, HashSet::from([p.local])))
        .collect();
    let mut visiting = HashSet::from([f.def_id]);
    let tail = block_param_deps(hir, body, &mut env, &mut visiting, &mut returned);
    returned.extend(tail);
    returned
}

fn block_param_deps(
    hir: &slime_hir::HirModule,
    block: &HirBlock,
    env: &mut HashMap<LocalId, HashSet<LocalId>>,
    visiting: &mut HashSet<DefId>,
    returned: &mut HashSet<LocalId>,
) -> HashSet<LocalId> {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                let deps = expr_param_deps(hir, init, env, visiting, returned);
                bind_pat_deps(pattern, &deps, env);
                if let Some(eb) = else_branch {
                    block_param_deps(hir, eb, env, visiting, returned);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                let deps = expr_param_deps(hir, value, env, visiting, returned);
                if let Some(place) = place_path_from_expr(target) {
                    env.entry(place.root).or_default().extend(deps);
                }
            }
            HirStmtKind::Expr { expr: e, .. } => {
                expr_param_deps(hir, e, env, visiting, returned);
            }
            _ => {}
        }
    }
    block
        .tail
        .as_deref()
        .map(|t| expr_param_deps(hir, t, env, visiting, returned))
        .unwrap_or_default()
}

fn expr_param_deps(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    env: &mut HashMap<LocalId, HashSet<LocalId>>,
    visiting: &mut HashSet<DefId>,
    returned: &mut HashSet<LocalId>,
) -> HashSet<LocalId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => env.get(lid).cloned().unwrap_or_default(),
        HirExprKind::Field { base, .. }
        | HirExprKind::Index { base, .. }
        | HirExprKind::Try(base)
        | HirExprKind::TypeApply { expr: base, .. } => {
            expr_param_deps(hir, base, env, visiting, returned)
        }
        HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => {
            block_param_deps(hir, b, env, visiting, returned)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_param_deps(hir, cond, env, visiting, returned);
            let mut out = block_param_deps(hir, then_branch, env, visiting, returned);
            if let Some(eb) = else_branch {
                out.extend(expr_param_deps(hir, eb, env, visiting, returned));
            }
            out
        }
        HirExprKind::Match { scrutinee, arms } => {
            let sc_deps = expr_param_deps(hir, scrutinee, env, visiting, returned);
            let mut out = HashSet::new();
            for arm in arms {
                let mut arm_env = env.clone();
                bind_pat_deps(&arm.pattern, &sc_deps, &mut arm_env);
                if let Some(g) = &arm.guard {
                    expr_param_deps(hir, g, &mut arm_env, visiting, returned);
                }
                out.extend(expr_param_deps(hir, &arm.body, &mut arm_env, visiting, returned));
            }
            out
        }
        HirExprKind::Loop { label, body: b } | HirExprKind::While { label, body: b, .. } | HirExprKind::For { label, body: b, .. } => {
            let mut out = HashSet::new();
            let mut breaks = Vec::new();
            for_each_loop_break_block_for(b, label.as_deref(), &mut |v| breaks.push(v));
            block_param_deps(hir, b, env, visiting, returned);
            for v in breaks {
                out.extend(expr_param_deps(hir, v, env, visiting, returned));
            }
            out
        }
        HirExprKind::Break { value: Some(v), .. } => expr_param_deps(hir, v, env, visiting, returned),
        HirExprKind::Return(Some(v)) | HirExprKind::Yield(v) => {
            let deps = expr_param_deps(hir, v, env, visiting, returned);
            returned.extend(deps);
            HashSet::new()
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            let mut out = HashSet::new();
            for e in es {
                out.extend(expr_param_deps(hir, e, env, visiting, returned));
            }
            out
        }
        HirExprKind::ArrayRepeat { value, .. } => expr_param_deps(hir, value, env, visiting, returned),
        HirExprKind::MapLit(entries) => {
            let mut out = HashSet::new();
            for (k, v) in entries {
                out.extend(expr_param_deps(hir, k, env, visiting, returned));
                out.extend(expr_param_deps(hir, v, env, visiting, returned));
            }
            out
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            let mut out = HashSet::new();
            for (_, v, _) in fields {
                out.extend(expr_param_deps(hir, v, env, visiting, returned));
            }
            if let Some(r) = rest {
                out.extend(expr_param_deps(hir, r, env, visiting, returned));
            }
            out
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            let mut out = HashSet::new();
            for a in args {
                out.extend(expr_param_deps(hir, &a.value, env, visiting, returned));
            }
            out
        }
        HirExprKind::Call { callee, args, .. } => {
            let mut out = HashSet::new();
            if let Some(Resolution::Def(did)) = callee_resolution(callee) {
                if let Some(callee_fn) = hir.fns.get(did) {
                    if visiting.insert(*did) {
                        let cret = callee_fn
                            .ret
                            .as_ref()
                            .map(|t| resolve_hir_type(hir, t))
                            .unwrap_or(Ty::Unit);
                        let loans = resolve_return_loans(hir, callee_fn, &cret, &mut Vec::new(), false);
                        let mut pos = 0usize;
                        for arg in args {
                            let slot = if let Some(label) = &arg.label {
                                callee_fn.params.iter().position(|p| &p.name == label)
                            } else {
                                let p = pos;
                                pos += 1;
                                Some(p)
                            };
                            let borrow = slot.is_some_and(|i| loans.borrows_param(i))
                                || loans.is_empty();
                            if borrow {
                                out.extend(expr_param_deps(hir, &arg.value, env, visiting, returned));
                            }
                        }
                        visiting.remove(did);
                        return out;
                    }
                }
            }
            for a in args {
                out.extend(expr_param_deps(hir, &a.value, env, visiting, returned));
            }
            out
        }
        HirExprKind::MethodCall { base, args, .. } => {
            let mut out = expr_param_deps(hir, base, env, visiting, returned);
            for a in args {
                out.extend(expr_param_deps(hir, &a.value, env, visiting, returned));
            }
            out
        }
        _ => HashSet::new(),
    }
}

/// Resolves and validates return-loan bitmasks for `f`.
pub(crate) fn resolve_return_loans(
    hir: &slime_hir::HirModule,
    f: &HirFn,
    ret_ty: &Ty,
    diags: &mut Vec<Diagnostic>,
    emit_errors: bool,
) -> ReturnLoanInfo {
    let has_view = contains_return_view_in(hir, ret_ty);
    let has_mut = contains_mut_view_in(hir, ret_ty);
    let only_mut = has_mut && all_views_are_mut_in(hir, ret_ty);
    let mut info = ReturnLoanInfo::default();

    let push = |diags: &mut Vec<Diagnostic>, d: Diagnostic| {
        if emit_errors {
            diags.push(d);
        }
    };

    if let Some(sources) = &f.return_from {
        if !has_view {
            push(
                diags,
                Diagnostic::error(format!(
                    "function `{}` has a `from` clause, but return type `{}` contains no borrowed view",
                    f.name,
                    ret_ty.display(hir)
                ))
                .with_code("E0409")
                .with_primary(f.span, "unexpected `from` clause")
                .with_help("remove the `from ...` clause or return a borrowed view (`str`, `[T]`, `view T`, `mut T`)"),
            );
            return info;
        }
        let mut seen = HashSet::new();
        let mut any_mut_source = false;
        for (src_name, src_local, src_span) in sources {
            let Some((idx, param)) = f
                .params
                .iter()
                .enumerate()
                .find(|(_, p)| Some(p.local) == *src_local || p.name == *src_name)
            else {
                push(
                    diags,
                    Diagnostic::error(format!(
                        "unknown parameter `{src_name}` in `from` clause of `{}`",
                        f.name
                    ))
                    .with_code("E0409")
                    .with_primary(*src_span, "no parameter with this name"),
                );
                continue;
            };
            if !seen.insert(idx) {
                push(
                    diags,
                    Diagnostic::error(format!(
                        "duplicate parameter `{src_name}` in `from` clause of `{}`",
                        f.name
                    ))
                    .with_code("E0409")
                    .with_primary(*src_span, "parameter listed more than once"),
                );
                continue;
            }
            if idx >= 64 {
                push(
                    diags,
                    Diagnostic::error(format!(
                        "parameter `{src_name}` exceeds the 64-parameter return-loan mask limit"
                    ))
                    .with_code("E0409")
                    .with_primary(*src_span, "too many parameters for return-loan tracking"),
                );
                continue;
            }
            let pty = param_ty(hir, f, param);
            if param.mode == ParamMode::Take {
                push(
                    diags,
                    Diagnostic::error(format!(
                        "cannot return a borrowed view from `take` parameter `{src_name}` because it is destroyed on return"
                    ))
                    .with_code("E0409")
                    .with_primary(*src_span, "`take` parameter is owned and dropped inside this function")
                    .with_help(format!("pass `{src_name}` by read or `mut` instead of `take`")),
                );
                continue;
            }
            if !is_param_borrowable(hir, &pty, param.mode) {
                push(
                    diags,
                    Diagnostic::error(format!(
                        "parameter `{src_name}` of Copy type `{}` cannot back a returned view",
                        pty.display(hir)
                    ))
                    .with_code("E0409")
                    .with_primary(*src_span, "read-only Copy parameter is passed by value")
                    .with_help(format!("mark `{src_name}` as `mut` or pass a non-Copy owner")),
                );
                continue;
            }
            let is_mut_src = is_param_mut_source(&pty, param.mode);
            if only_mut && !is_mut_src {
                let msg = if matches!(pty, Ty::View(_)) {
                    format!(
                        "cannot escalate read-only view parameter `{src_name}` to mutable return type `{}`",
                        ret_ty.display(hir)
                    )
                } else {
                    format!(
                        "cannot return mutable view `{}` from read-only parameter `{src_name}`",
                        ret_ty.display(hir)
                    )
                };
                push(
                    diags,
                    Diagnostic::error(msg)
                        .with_code("E0405")
                        .with_primary(*src_span, "source parameter is not mutable")
                        .with_help(format!("declare parameter `{src_name}` as `mut`")),
                );
                continue;
            }
            if is_mut_src {
                any_mut_source = true;
            }
            let loan_mut = has_mut && is_mut_src;
            set_loan_bit(&mut info, idx, loan_mut);
        }
        if has_mut && !only_mut && !any_mut_source {
            push(
                diags,
                Diagnostic::error(format!(
                    "return type `{}` contains a mutable view, but no parameter in `from` is mutable",
                    ret_ty.display(hir)
                ))
                .with_code("E0405")
                .with_primary(f.span, "no mutable source parameter")
                .with_help("mark the backing parameter `mut` in the signature"),
            );
        }
        return info;
    }

    if !has_view {
        return info;
    }

    // Method default: tie returned views to `self`.
    if let Some((idx, self_param)) = f.params.iter().enumerate().find(|(_, p)| p.is_self) {
        let self_ty = param_ty(hir, f, self_param);
        if self_param.mode == ParamMode::Take {
            push(
                diags,
                Diagnostic::error(format!(
                    "method `{}` takes `self` by value and cannot return a view borrowed from `self`",
                    f.name
                ))
                .with_code("E0409")
                .with_primary(self_param.span, "`take self` is dropped when this method returns")
                .with_help("use `self` or `mut self`, or add an explicit `from <param>` clause"),
            );
            return info;
        }
        let self_mut = is_param_mut_source(&self_ty, self_param.mode);
        if has_mut && !self_mut {
            push(
                diags,
                Diagnostic::error(format!(
                    "method `{}` returns mutable view `{}` but `self` is not mutable",
                    f.name,
                    ret_ty.display(hir)
                ))
                .with_code("E0405")
                .with_primary(self_param.span, "receiver is read-only")
                .with_help("change receiver to `mut self` or add an explicit `from <mut_param>` clause"),
            );
        }
        set_loan_bit(&mut info, idx, has_mut && self_mut);
        return info;
    }

    // Free function default: auto-tie when exactly one borrowable parameter exists.
    let borrowable: Vec<(usize, &HirParam, Ty)> = f
        .params
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let pty = param_ty(hir, f, p);
            is_param_borrowable(hir, &pty, p.mode).then_some((i, p, pty))
        })
        .collect();

    match borrowable.as_slice() {
        [] => info,
        [(idx, param, pty)] => {
            let is_mut_src = is_param_mut_source(pty, param.mode);
            if has_mut && !is_mut_src {
                let msg = if matches!(pty, Ty::View(_)) {
                    format!(
                        "cannot escalate read-only view parameter `{}` to mutable return type `{}`",
                        param.name,
                        ret_ty.display(hir)
                    )
                } else {
                    format!(
                        "cannot return mutable view `{}` from read-only parameter `{}`",
                        ret_ty.display(hir),
                        param.name
                    )
                };
                push(
                    diags,
                    Diagnostic::error(msg)
                        .with_code("E0405")
                        .with_primary(param.span, "source parameter is not mutable")
                        .with_help(format!("declare parameter `{}` as `mut`", param.name)),
                );
            }
            set_loan_bit(&mut info, *idx, has_mut && is_mut_src);
            info
        }
        many => {
            let inferred = if emit_errors {
                suggest_from_body_params(hir, f)
            } else {
                HashSet::new()
            };
            let suggested: Vec<&str> = {
                let exact: Vec<&str> = many
                    .iter()
                    .filter(|(_, p, _)| inferred.contains(&p.local))
                    .map(|(_, p, _)| p.name.as_str())
                    .collect();
                if exact.is_empty() {
                    many.iter().map(|(_, p, _)| p.name.as_str()).collect()
                } else {
                    exact
                }
            };
            let list = many
                .iter()
                .map(|(_, p, _)| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let suggestion = format!("-> {} from {}", ret_ty.display(hir), suggested.join(", "));
            push(
                diags,
                Diagnostic::error(format!(
                    "function `{}` returns `{}` with multiple borrowable parameters ({list}); add a `from` clause",
                    f.name,
                    ret_ty.display(hir)
                ))
                .with_code("E0409")
                .with_primary(f.span, "ambiguous return-view source")
                .with_help(format!("specify which parameter(s) the return value borrows: `{suggestion}`")),
            );
            // Still record all candidates so downstream body checks avoid spurious cascading errors.
            for (idx, param, pty) in many {
                let is_mut_src = is_param_mut_source(pty, param.mode);
                set_loan_bit(&mut info, *idx, has_mut && is_mut_src);
            }
            info
        }
    }
}

/// Validates a returned view expression against the enclosing function's `ReturnLoanInfo`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_return_view_expr(
    hir: &slime_hir::HirModule,
    fn_name: &str,
    params: &[HirParam],
    loan_info: ReturnLoanInfo,
    explicit_from: bool,
    expr: &HirExpr,
    ret_ty: &Ty,
    expr_types: &crate::checker::HirIdMap<Ty>,
    local_types: &HashMap<LocalId, Ty>,
    fn_sigs: &HashMap<DefId, SharedSignature>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    borrowed_views: &HashMap<LocalId, BorrowedViewInfo>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut param_index_by_local: HashMap<LocalId, usize> = HashMap::new();
    for (i, p) in params.iter().enumerate() {
        param_index_by_local.insert(p.local, i);
    }

    let mut origins = Vec::new();
    let mut temp_spans = Vec::new();
    collect_expr_view_origins(
        hir,
        expr,
        Some(ret_ty),
        expr_types,
        fn_sigs,
        call_trait_ids,
        borrowed_views,
        &mut origins,
        &mut temp_spans,
    );
    for tsp in temp_spans {
        diags.push(
            Diagnostic::error(format!(
                "borrowed view of temporary value cannot escape `{fn_name}`"
            ))
            .with_code("E0409")
            .with_primary(tsp, "dangling view escapes temporary storage")
            .with_help("return an owned value or borrow from a function parameter instead"),
        );
    }

    // Reject duplicate/overlapping mutable views returned inside one tuple expression
    // (resolving view bindings and helper calls back to their underlying owners).
    if let (Ty::Tuple(ts), HirExprKind::Tuple(es)) = (ret_ty, &expr.kind) {
        let mut mut_slots: Vec<(LocalId, Vec<String>, Span)> = Vec::new();
        for (t, e) in ts.iter().zip(es.iter()) {
            if !contains_mut_view_in(hir, t) {
                continue;
            }
            let slot_targets: Vec<(LocalId, Vec<String>, Span)> =
                if let Some((root, fields)) = extract_place_path(e) {
                    if let Some(owners) = borrowed_views.get(&root) {
                        owners.sources.iter().map(|o| (o.root, Vec::new(), e.span)).collect()
                    } else {
                        vec![(root, fields, e.span)]
                    }
                } else {
                    let mut origins = Vec::new();
                    let mut ignored_temps = Vec::new();
                    collect_expr_view_origins(
                        hir,
                        e,
                        Some(t),
                        expr_types,
                        fn_sigs,
                        call_trait_ids,
                        borrowed_views,
                        &mut origins,
                        &mut ignored_temps,
                    );
                    origins.into_iter().map(|(o, sp)| (o, Vec::new(), sp)).collect()
                };
            for (root, fields, span) in slot_targets {
                if let Some((_, _, prev_span)) = mut_slots
                    .iter()
                    .find(|(r, pf, _)| *r == root && paths_overlap(pf, &fields))
                {
                    let rname = hir.local(root).map_or("?", |l| l.name.as_str());
                    diags.push(
                        Diagnostic::error(format!(
                            "cannot return overlapping mutable views of `{rname}` in the same tuple"
                        ))
                        .with_code("E0404")
                        .with_primary(span, "aliases another mutable view in this return tuple")
                        .with_secondary(*prev_span, "first mutable view borrowed here")
                        .with_help("borrow disjoint fields or return a single mutable view"),
                    );
                } else {
                    mut_slots.push((root, fields, span));
                }
            }
        }
    }

    let expects_mut = contains_mut_view_in(hir, ret_ty);
    let only_mut = expects_mut && all_views_are_mut_in(hir, ret_ty);
    let mut reported_owners = HashSet::new();

    // Check slot-by-slot mutability when returning tuples or Option/Result directly.
    if expects_mut {
        check_mut_return_slots(
            hir,
            expr,
            ret_ty,
            params,
            &param_index_by_local,
            local_types,
            expr_types,
            diags,
        );
    }

    for (owner, origin_span) in origins {
        if !reported_owners.insert(owner) {
            continue;
        }
        let owner_name = hir.local(owner).map_or("?", |l| l.name.as_str());
        let owner_span = hir.local(owner).map(|l| l.span);
        let Some(&param_idx) = param_index_by_local.get(&owner) else {
            let mut diag = Diagnostic::error(format!(
                "borrowed view derived from local `{owner_name}` cannot escape `{fn_name}`"
            ))
            .with_code("E0409")
            .with_primary(origin_span, "dangling view escapes local owner");
            if let Some(os) = owner_span {
                diag = diag.with_secondary(os, format!("local `{owner_name}` is destroyed when `{fn_name}` returns"));
            }
            diag = diag.with_help("return an owned value or borrow from a function parameter instead");
            diags.push(diag);
            continue;
        };

        let param = &params[param_idx];
        if param.mode == ParamMode::Take {
            diags.push(
                Diagnostic::error(format!(
                    "borrowed view derived from `take` parameter `{owner_name}` cannot escape `{fn_name}`"
                ))
                .with_code("E0409")
                .with_primary(origin_span, "view borrows a `take` parameter dropped on return")
                .with_help(format!("pass `{owner_name}` by read or `mut` instead of `take`")),
            );
            continue;
        }

        if !loan_info.borrows_param(param_idx) {
            let current = loan_info.param_names(params);
            let help = if explicit_from || !current.is_empty() {
                let mut next = current;
                next.push(owner_name);
                format!("update return clause to `from {}`", next.join(", "))
            } else {
                format!("add `from {owner_name}` to the signature of `{fn_name}`")
            };
            diags.push(
                Diagnostic::error(format!(
                    "returned view borrows parameter `{owner_name}`, which is not declared in the return-loan set of `{fn_name}`"
                ))
                .with_code("E0409")
                .with_primary(origin_span, format!("view derived from undeclared parameter `{owner_name}`"))
                .with_help(help),
            );
            continue;
        }

        if only_mut {
            let pty = local_types
                .get(&owner)
                .cloned()
                .unwrap_or_else(|| param_ty_only(hir, param));
            if !is_param_mut_source(&pty, param.mode) {
                diags.push(
                    Diagnostic::error(format!(
                        "cannot return mutable view derived from read-only parameter `{owner_name}`"
                    ))
                    .with_code("E0405")
                    .with_primary(origin_span, "cannot escalate read-only source to `mut` view")
                    .with_help(format!("declare parameter `{owner_name}` as `mut`")),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn check_mut_return_slots(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    ret_ty: &Ty,
    params: &[HirParam],
    param_index_by_local: &HashMap<LocalId, usize>,
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    diags: &mut Vec<Diagnostic>,
) {
    match (ret_ty, &expr.kind) {
        (_, HirExprKind::If { then_branch, else_branch, .. }) => {
            if let Some(t) = &then_branch.tail {
                check_mut_return_slots(hir, t, ret_ty, params, param_index_by_local, local_types, expr_types, diags);
            }
            if let Some(e) = else_branch {
                check_mut_return_slots(hir, e, ret_ty, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (_, HirExprKind::Block(b)) => {
            if let Some(t) = &b.tail {
                check_mut_return_slots(hir, t, ret_ty, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (_, HirExprKind::Match { arms, .. }) => {
            for arm in arms {
                check_mut_return_slots(hir, &arm.body, ret_ty, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (Ty::Tuple(ts), HirExprKind::Tuple(es)) => {
            for (t, e) in ts.iter().zip(es.iter()) {
                check_mut_return_slots(hir, e, t, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (Ty::Option(inner), HirExprKind::Call { callee, args, .. })
            if matches!(&callee.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Some), .. }) =>
        {
            if let Some(arg) = args.first() {
                check_mut_return_slots(hir, &arg.value, inner, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (Ty::Result(ok, _), HirExprKind::Call { callee, args, .. })
            if matches!(&callee.kind, HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Ok), .. }) =>
        {
            if let Some(arg) = args.first() {
                check_mut_return_slots(hir, &arg.value, ok, params, param_index_by_local, local_types, expr_types, diags);
            }
        }
        (Ty::Named(eid, type_args), HirExprKind::EnumShorthand { name: variant, args: Some(args), .. }) => {
            if let Some(var) = hir
                .enums
                .get(eid)
                .and_then(|e| e.variants.iter().find(|v| &v.name == variant))
            {
                match &var.kind {
                    slime_hir::HirVariantKind::Tuple(tys) => {
                        for (ft, arg) in tys.iter().zip(args.iter()) {
                            let mut slot_ty = resolve_hir_type(hir, ft);
                            if !type_args.is_empty() {
                                slot_ty = subst_ty(&slot_ty, type_args);
                            }
                            check_mut_return_slots(hir, &arg.value, &slot_ty, params, param_index_by_local, local_types, expr_types, diags);
                        }
                    }
                    slime_hir::HirVariantKind::Struct(fields) => {
                        for arg in args {
                            if let Some(name) = &arg.label {
                                if let Some(field) = fields.iter().find(|f| &f.name == name) {
                                    let mut slot_ty = resolve_hir_type(hir, &field.ty);
                                    if !type_args.is_empty() {
                                        slot_ty = subst_ty(&slot_ty, type_args);
                                    }
                                    check_mut_return_slots(hir, &arg.value, &slot_ty, params, param_index_by_local, local_types, expr_types, diags);
                                }
                            }
                        }
                    }
                    slime_hir::HirVariantKind::Unit => {}
                }
            }
        }
        (Ty::Named(eid, type_args), HirExprKind::Call { callee, args, .. })
            if matches!(callee_resolution(callee), Some(Resolution::Variant(ve, _)) if ve == eid) =>
        {
            if let Some(Resolution::Variant(_, vid)) = callee_resolution(callee) {
                if let Some(var) = hir
                    .enums
                    .get(eid)
                    .and_then(|e| e.variants.get(*vid))
                {
                    if let slime_hir::HirVariantKind::Tuple(tys) = &var.kind {
                        for (ft, arg) in tys.iter().zip(args.iter()) {
                            let mut slot_ty = resolve_hir_type(hir, ft);
                            if !type_args.is_empty() {
                                slot_ty = subst_ty(&slot_ty, type_args);
                            }
                            check_mut_return_slots(hir, &arg.value, &slot_ty, params, param_index_by_local, local_types, expr_types, diags);
                        }
                    }
                }
            }
        }
        (Ty::Named(sid, type_args), HirExprKind::StructLit { fields, .. }) => {
            if let Some(st) = hir.structs.get(sid) {
                for (fname, fexpr, _) in fields {
                    if let Some(field) = st.fields.iter().find(|f| &f.name == fname) {
                        let mut slot_ty = resolve_hir_type(hir, &field.ty);
                        if !type_args.is_empty() {
                            slot_ty = subst_ty(&slot_ty, type_args);
                        }
                        check_mut_return_slots(hir, fexpr, &slot_ty, params, param_index_by_local, local_types, expr_types, diags);
                    }
                }
            }
        }
        (Ty::MutView(_), _) => {
            // Check direct source mutability (skipping non-view literals which already fail type check).
            if let Some((root, _)) = extract_place_path(expr) {
                let root_ty = local_types.get(&root).cloned().unwrap_or(Ty::Error);
                let root_name = hir.local(root).map_or("?", |l| l.name.as_str());
                let is_mutable = if let Some(&pidx) = param_index_by_local.get(&root) {
                    is_param_mut_source(&root_ty, params[pidx].mode)
                } else {
                    match &root_ty {
                        Ty::View(_) => false,
                        Ty::MutView(_) | Ty::MapEntry(..) => true,
                        _ => hir.local(root).is_some_and(|l| l.is_mut),
                    }
                };
                if !is_mutable {
                    diags.push(
                        Diagnostic::error(format!(
                            "cannot return a mutable view of read-only binding `{root_name}`"
                        ))
                        .with_code("E0405")
                        .with_primary(expr.span, "cannot escalate shared/immutable access to `mut` view")
                        .with_help(format!("declare `{root_name}` as `mut` or return `view ...` instead")),
                    );
                }
            } else if matches!(expr.kind, HirExprKind::Call { .. } | HirExprKind::MethodCall { .. }) {
                let got_ty = expr_types.get(&expr.id).cloned().unwrap_or(Ty::Error);
                if matches!(got_ty, Ty::View(_)) {
                    diags.push(
                        Diagnostic::error("cannot escalate read-only view return value to `mut` view")
                            .with_code("E0405")
                            .with_primary(expr.span, "call returns read-only `view`"),
                    );
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn param_ty_only(hir: &slime_hir::HirModule, p: &HirParam) -> Ty {
    p.ty.as_ref()
        .map(|t| resolve_hir_type(hir, t))
        .unwrap_or(Ty::Error)
}
