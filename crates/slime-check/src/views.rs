//! Lifetime-free returned views (`view T`, `mut T`, contextual `from`),
//! compact return-loan bitmasks, escape/mutability validation, and NLL caller loan checking.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirParam, HirPattern,
    HirPatternKind, HirStmt, HirStmtKind, LocalId, Resolution,
};
use slime_syntax::ast::{ArgMode, Literal, ParamMode};

use crate::checker::{resolve_hir_type, FnSigInfo};
use crate::ty::Ty;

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

fn contains_return_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::ColumnsView { .. } | Ty::MapEntry(..) | Ty::DynTrait(_) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_return_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(h) = hir {
                if let Some(s) = h.structs.get(id) {
                    if s.is_view {
                        return true;
                    }
                    if visiting.insert(*id) {
                        let any = s.fields.iter().any(|f| {
                            let fty = resolve_hir_type(h, &f.ty);
                            contains_return_view_inner(Some(h), &fty, visiting)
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

fn contains_mut_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::MutView(_) | Ty::MapEntry(..) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::DynTrait(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_mut_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(h) = hir {
                if let Some(s) = h.structs.get(id) {
                    if visiting.insert(*id) {
                        let any = s.fields.iter().any(|f| {
                            let fty = resolve_hir_type(h, &f.ty);
                            contains_mut_view_inner(Some(h), &fty, visiting)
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

fn all_views_are_mut(ty: &Ty) -> bool {
    match ty {
        Ty::MutView(_) | Ty::MapEntry(..) => true,
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::ColumnsView { .. } => false,
        Ty::Tuple(fields) | Ty::Named(_, fields) => fields
            .iter()
            .filter(|t| contains_return_view(t))
            .all(all_views_are_mut),
        Ty::Option(t)
        | Ty::Array(t, _)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t) => !contains_return_view(t) || all_views_are_mut(t),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            (!contains_return_view(a) || all_views_are_mut(a))
                && (!contains_return_view(b) || all_views_are_mut(b))
        }
        _ => true,
    }
}

/// True when `ty` contains a non-`str` view (`view T`, `mut T`, `view struct`, or nested view inside
/// `Option`/`Result`/tuples/etc.) handled by the T05 return-loan & escape engine.
pub(crate) fn uses_t05_view_rules_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    contains_return_view_in(hir, ty) && !matches!(ty, Ty::Str | Ty::Slice(_))
}

fn param_ty(hir: &slime_hir::HirModule, f: &HirFn, p: &HirParam) -> Ty {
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

fn is_param_borrowable(hir: &slime_hir::HirModule, ty: &Ty, mode: ParamMode) -> bool {
    if mode == ParamMode::Take {
        return false;
    }
    if mode == ParamMode::Mut || contains_return_view_in(hir, ty) {
        return true;
    }
    !matches!(ty, Ty::Error | Ty::Never) && !ty.is_copy(hir)
}

fn is_param_mut_source(ty: &Ty, mode: ParamMode) -> bool {
    match mode {
        ParamMode::Take => false,
        ParamMode::Mut => !matches!(ty, Ty::View(_)),
        ParamMode::Read => matches!(ty, Ty::MutView(_)),
    }
}

fn set_loan_bit(info: &mut ReturnLoanInfo, idx: usize, mutable: bool) {
    if idx >= 64 {
        return;
    }
    if mutable {
        info.mut_mask |= 1u64 << idx;
    } else {
        info.shared_mask |= 1u64 << idx;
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
    let has_mut = contains_mut_view(ret_ty);
    let only_mut = has_mut && all_views_are_mut(ret_ty);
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
            let names: Vec<&str> = many.iter().map(|(_, p, _)| p.name.as_str()).collect();
            let list = names.join(", ");
            let suggestion = format!("-> {} from {list}", ret_ty.display(hir));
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
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    borrowed_views: &HashMap<LocalId, Vec<LocalId>>,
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
            if !contains_mut_view(t) {
                continue;
            }
            let slot_targets: Vec<(LocalId, Vec<String>, Span)> =
                if let Some((root, fields)) = extract_place_path(e) {
                    if let Some(owners) = borrowed_views.get(&root) {
                        owners.iter().map(|&o| (o, Vec::new(), e.span)).collect()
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

    let expects_mut = contains_mut_view(ret_ty);
    let only_mut = expects_mut && all_views_are_mut(ret_ty);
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
fn check_mut_return_slots(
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

fn param_ty_only(hir: &slime_hir::HirModule, p: &HirParam) -> Ty {
    p.ty.as_ref()
        .map(|t| resolve_hir_type(hir, t))
        .unwrap_or(Ty::Error)
}

#[allow(clippy::too_many_arguments)]
fn collect_expr_view_origins(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    expected_ty: Option<&Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    borrowed_views: &HashMap<LocalId, Vec<LocalId>>,
    out: &mut Vec<(LocalId, Span)>,
    temps: &mut Vec<Span>,
) {
    if expected_ty.is_some_and(|t| !contains_return_view_in(hir, t)) {
        return;
    }
    match &expr.kind {
        // String literals are static storage with no local owner.
        HirExprKind::Literal(Literal::String(_) | Literal::RawString { .. }) => {}
        HirExprKind::Array(_) | HirExprKind::ArrayRepeat { .. } => {
            if expected_ty.is_some_and(|t| contains_return_view_in(hir, t))
                || expr_types.get(&expr.id).is_some_and(|t| matches!(t, Ty::Slice(_)))
            {
                temps.push(expr.span);
            }
        }
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if let Some(owners) = borrowed_views.get(lid) {
                for &o in owners {
                    out.push((o, expr.span));
                }
            } else {
                out.push((*lid, expr.span));
            }
        }
        HirExprKind::Field { base, .. }
        | HirExprKind::Index { base, .. }
        | HirExprKind::Try(base)
        | HirExprKind::TypeApply { expr: base, .. } => {
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Block(b) => {
            if let Some(tail) = &b.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            if let Some(tail) = &then_branch.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
            if let Some(e) = else_branch {
                collect_expr_view_origins(hir, e, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_expr_view_origins(hir, &arm.body, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Tuple(elems) => {
            let slot_tys = match expected_ty {
                Some(Ty::Tuple(ts)) => Some(ts.as_slice()),
                _ => None,
            };
            for (i, e) in elems.iter().enumerate() {
                let slot_ty = slot_tys.and_then(|ts| ts.get(i));
                if slot_ty.is_some_and(contains_return_view)
                    || (slot_ty.is_none() && expr_types.get(&e.id).map_or(true, contains_return_view))
                {
                    collect_expr_view_origins(hir, e, slot_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            if let HirExprKind::Path {
                res: Resolution::Builtin(sym @ (BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err)),
                ..
            } = &callee.kind
            {
                if let Some(arg) = args.first() {
                    let inner_ty = match (sym, expected_ty) {
                        (BuiltinSym::Some, Some(Ty::Option(t))) => Some(t.as_ref()),
                        (BuiltinSym::Ok, Some(Ty::Result(ok, _))) => Some(ok.as_ref()),
                        (BuiltinSym::Err, Some(Ty::Result(_, err))) => Some(err.as_ref()),
                        _ => None,
                    };
                    if inner_ty.is_some_and(contains_return_view)
                        || (inner_ty.is_none()
                            && expr_types.get(&arg.value.id).map_or(true, contains_return_view))
                    {
                        collect_expr_view_origins(hir, &arg.value, inner_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                    }
                }
                return;
            }
            if let HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } = &callee.kind
            {
                if let Some(sig) = fn_sigs.get(did) {
                    for (i, arg) in args.iter().enumerate() {
                        if sig.return_loans.borrows_param(i) {
                            collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                        }
                    }
                    return;
                }
            }
            for arg in args {
                if expr_types.get(&arg.value.id).map_or(true, contains_return_view) {
                    collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::MethodCall {
            base,
            method,
            args,
            ..
        } => {
            if let Some(mid) = resolve_method_def(hir, base, method, expr.id, expr_types, call_trait_ids) {
                if let Some(sig) = fn_sigs.get(&mid) {
                    if sig.return_loans.borrows_param(0) {
                        collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                    }
                    for (i, arg) in args.iter().enumerate() {
                        if sig.return_loans.borrows_param(i + 1) {
                            collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                        }
                    }
                    return;
                }
            }
            if collection_return_loan(hir, expr_types, base, method, expr_types.get(&expr.id)).is_some() {
                collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                return;
            }
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            for arg in args {
                if expr_types.get(&arg.value.id).map_or(true, contains_return_view) {
                    collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::Provide { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_expr_view_origins(hir, tail, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            if matches!(expected_ty, Some(Ty::View(_) | Ty::MutView(_))) {
                temps.push(expr.span);
            } else {
                for (_, fexpr, _) in fields {
                    if expr_types.get(&fexpr.id).map_or(true, contains_return_view) {
                        collect_expr_view_origins(hir, fexpr, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn collection_return_loan(
    hir: &slime_hir::HirModule,
    expr_types: &crate::checker::HirIdMap<Ty>,
    base: &HirExpr,
    method: &str,
    ret_ty: Option<&Ty>,
) -> Option<bool> {
    let base_ty = match expr_types.get(&base.id)? {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    let ret_has_view = ret_ty.is_some_and(|t| contains_return_view_in(hir, t));
    match (base_ty, method) {
        (Ty::VecList(_), "get_mut" | "first_mut" | "last_mut")
        | (Ty::Map(..), "get_mut" | "entry")
        | (Ty::MapEntry(..), "or_insert" | "or_insert_with") => Some(true),
        (Ty::Owned(_), "view" | "raw" | "raw_str")
        | (Ty::String | Ty::Str | Ty::VecList(_) | Ty::Slice(_), "slice")
        | (Ty::String | Ty::Str, "trim" | "trim_start" | "trim_end" | "split_once" | "split" | "lines" | "bytes")
        | (Ty::Str, "as_bytes") => Some(false),
        (Ty::VecList(_), "get" | "first" | "last" | "find")
        | (Ty::Map(..), "get")
            if ret_has_view =>
        {
            Some(false)
        }
        _ => None,
    }
}

pub(super) fn resolve_method_def(
    hir: &slime_hir::HirModule,
    base: &HirExpr,
    method: &str,
    call_id: slime_hir::HirId,
    expr_types: &crate::checker::HirIdMap<Ty>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
) -> Option<DefId> {
    let base_ty = match expr_types.get(&base.id)? {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    let owner = match base_ty {
        Ty::Named(did, _) => Some(*did),
        Ty::View(inner) | Ty::MutView(inner) => match inner.as_ref() {
            Ty::Named(did, _) => Some(*did),
            _ => None,
        },
        Ty::TypeRef(inner) => match inner.as_ref() {
            Ty::Named(did, _) => Some(*did),
            _ => None,
        },
        _ => None,
    }?;
    if let Some(&tid) = call_trait_ids.get(&call_id) {
        if let Some(cands) = hir.all_trait_impl_methods.get(&(owner, method.to_owned())) {
            return cands.iter().find(|c| c.trait_id == tid).map(|c| c.fn_id);
        }
    }
    hir.inherent_methods
        .get(&(owner, method.to_owned()))
        .copied()
        .or_else(|| {
            hir.all_trait_impl_methods
                .get(&(owner, method.to_owned()))
                .and_then(|cs| cs.first().map(|c| c.fn_id))
        })
        .or_else(|| {
            hir.trait_impl_methods
                .get(&(owner, method.to_owned()))
                .map(|&(_, mid)| mid)
        })
}

fn extract_place_path(expr: &HirExpr) -> Option<(LocalId, Vec<String>)> {
    match &expr.kind {
        HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } if segments.len() == 1 => Some((*lid, Vec::new())),
        HirExprKind::Field { base, field, .. } => {
            let (root, mut fields) = extract_place_path(base)?;
            fields.push(field.clone());
            Some((root, fields))
        }
        HirExprKind::Index { base, .. } => extract_place_path(base),
        _ => None,
    }
}

fn paths_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Loan {
    owner: LocalId,
    fields: Vec<String>,
    mutable: bool,
    origin: Span,
}

/// Runs NLL caller-side loan checking across `body` so calling any view-returning function or
/// method holds shared/exclusive loans on its `from` source arguments until the returned view's
/// last read or write.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_caller_loans(
    hir: &slime_hir::HirModule,
    params: &[HirParam],
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    mut_access_exprs: &HashSet<slime_hir::HirId>,
    body: &HirBlock,
    diags: &mut Vec<Diagnostic>,
) {
    let mut name_to_local = HashMap::new();
    for p in params {
        name_to_local.insert(p.name.clone(), p.local);
    }
    let mut from_constraints = HashMap::new();
    let mut loans_by_local: HashMap<LocalId, Vec<Loan>> = HashMap::new();
    for p in params {
        if !p.from_sources.is_empty() {
            let mut allowed = Vec::new();
            for src_name in &p.from_sources {
                let Some(&src_lid) = name_to_local.get(src_name) else {
                    diags.push(
                        Diagnostic::error(format!(
                            "unknown binding `{src_name}` in `from` clause of parameter `{}`",
                            p.name
                        ))
                        .with_code("E0409")
                        .with_primary(p.span, "no parameter with this name"),
                    );
                    continue;
                };
                allowed.push(src_lid);
                let entry = loans_by_local.entry(p.local).or_default();
                LoanAnalyzer::push_loan(
                    entry,
                    Loan {
                        owner: src_lid,
                        fields: Vec::new(),
                        mutable: false,
                        origin: p.span,
                    },
                );
            }
            from_constraints.insert(p.local, allowed);
        }
    }
    let mut analyzer = LoanAnalyzer {
        hir,
        local_types,
        expr_types,
        fn_sigs,
        call_trait_ids,
        mut_access_exprs,
        name_to_local,
        from_constraints,
        loans_by_local,
        tuple_loans_by_local: HashMap::new(),
        emitted: HashSet::new(),
        diags,
    };
    analyzer.collect_block(body);
    if analyzer.loans_by_local.is_empty() {
        return;
    }
    let mut live = HashSet::new();
    analyzer.walk_block(body, &mut live, true);
}

struct LoanAnalyzer<'a> {
    hir: &'a slime_hir::HirModule,
    local_types: &'a HashMap<LocalId, Ty>,
    expr_types: &'a crate::checker::HirIdMap<Ty>,
    fn_sigs: &'a HashMap<DefId, FnSigInfo>,
    call_trait_ids: &'a crate::checker::HirIdMap<DefId>,
    mut_access_exprs: &'a HashSet<slime_hir::HirId>,
    name_to_local: HashMap<String, LocalId>,
    from_constraints: HashMap<LocalId, Vec<LocalId>>,
    loans_by_local: HashMap<LocalId, Vec<Loan>>,
    tuple_loans_by_local: HashMap<LocalId, Vec<Vec<Loan>>>,
    emitted: HashSet<(u32, u32, u32)>,
    diags: &'a mut Vec<Diagnostic>,
}

impl<'a> LoanAnalyzer<'a> {
    fn expr_loans(&self, expr: &HirExpr) -> Vec<Loan> {
        let mut out = Vec::new();
        self.collect_expr_loans(expr, &mut out, true);
        out
    }

    fn push_loan(out: &mut Vec<Loan>, loan: Loan) {
        if let Some(existing) = out
            .iter_mut()
            .find(|l| l.owner == loan.owner && l.fields == loan.fields)
        {
            existing.mutable |= loan.mutable;
            return;
        }
        out.push(loan);
    }

    fn add_place_loan(&self, expr: &HirExpr, mutable: bool, origin: Span, out: &mut Vec<Loan>) {
        if let Some((root, fields)) = extract_place_path(expr) {
            // Record the direct parent local loan as well as all transitive ancestor loans
            // so mutating/reading an intermediate view (`v`) while a sub-view (`c`) is live is caught.
            Self::push_loan(
                out,
                Loan {
                    owner: root,
                    fields,
                    mutable,
                    origin,
                },
            );
            if let Some(existing) = self.loans_by_local.get(&root) {
                for l in existing {
                    let mut merged = l.clone();
                    merged.mutable |= mutable;
                    merged.origin = origin;
                    Self::push_loan(out, merged);
                }
            }
        } else {
            let mut inner = Vec::new();
            self.collect_expr_loans(expr, &mut inner, true);
            for mut l in inner {
                l.mutable |= mutable;
                l.origin = origin;
                Self::push_loan(out, l);
            }
        }
    }

    fn collect_expr_loans(&self, expr: &HirExpr, out: &mut Vec<Loan>, include_self_view: bool) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if let Some(existing) = self.loans_by_local.get(lid) {
                    for l in existing {
                        Self::push_loan(out, l.clone());
                    }
                } else if include_self_view
                    && self
                        .local_types
                        .get(lid)
                        .is_some_and(|t| contains_return_view_in(self.hir, t))
                {
                    Self::push_loan(
                        out,
                        Loan {
                            owner: *lid,
                            fields: Vec::new(),
                            mutable: false,
                            origin: expr.span,
                        },
                    );
                }
            }
            HirExprKind::StructLit { fields, .. } => {
                for (_, fexpr, _) in fields {
                    self.collect_expr_loans(fexpr, out, include_self_view);
                }
            }
            HirExprKind::Index { base, index } => {
                if matches!(index.kind, HirExprKind::Range { .. })
                    && matches!(self.expr_types.get(&base.id), Some(Ty::String))
                {
                    self.add_place_loan(base, false, expr.span, out);
                } else {
                    let keep_self = include_self_view
                        && self
                            .expr_types
                            .get(&expr.id)
                            .is_some_and(|t| contains_return_view_in(self.hir, t));
                    self.collect_expr_loans(base, out, keep_self);
                }
            }
            HirExprKind::Field { base, .. } => {
                let keep_self = include_self_view
                    && self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(|t| contains_return_view_in(self.hir, t));
                self.collect_expr_loans(base, out, keep_self);
            }
            HirExprKind::Try(base) | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_expr_loans(base, out, include_self_view);
            }
            HirExprKind::Block(b) => {
                if let Some(t) = &b.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
            }
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(t) = &then_branch.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
                if let Some(e) = else_branch {
                    self.collect_expr_loans(e, out, include_self_view);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_expr_loans(&arm.body, out, include_self_view);
                }
            }
            HirExprKind::Tuple(elems) => {
                for e in elems {
                    self.collect_expr_loans(e, out, include_self_view);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path {
                    res: Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err),
                    ..
                } = &callee.kind
                {
                    if let Some(arg) = args.first() {
                        self.collect_expr_loans(&arg.value, out, include_self_view);
                    }
                    return;
                }
                if matches!(
                    &callee.kind,
                    HirExprKind::Path {
                        res: Resolution::Builtin(BuiltinSym::FnFmtInto),
                        ..
                    }
                ) {
                    if let Some(arg) = args.first() {
                        self.add_place_loan(&arg.value, false, expr.span, out);
                    }
                    return;
                }
                if let HirExprKind::Path {
                    res: Resolution::Def(did),
                    ..
                } = &callee.kind
                {
                    if let Some(sig) = self.fn_sigs.get(did) {
                        if !sig.return_loans.is_empty() {
                            for (i, arg) in args.iter().enumerate() {
                                if sig.return_loans.borrows_param(i) {
                                    self.add_place_loan(
                                        &arg.value,
                                        sig.return_loans.borrows_mut(i),
                                        expr.span,
                                        out,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                if let Some(mid) = resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    self.expr_types,
                    self.call_trait_ids,
                ) {
                    if let Some(sig) = self.fn_sigs.get(&mid) {
                        if !sig.return_loans.is_empty() {
                            if sig.return_loans.borrows_param(0) {
                                self.add_place_loan(
                                    base,
                                    sig.return_loans.borrows_mut(0),
                                    expr.span,
                                    out,
                                );
                            }
                            for (i, arg) in args.iter().enumerate() {
                                if sig.return_loans.borrows_param(i + 1) {
                                    self.add_place_loan(
                                        &arg.value,
                                        sig.return_loans.borrows_mut(i + 1),
                                        expr.span,
                                        out,
                                    );
                                }
                            }
                        }
                    }
                } else if let Some(is_mut) = collection_return_loan(
                    self.hir,
                    self.expr_types,
                    base,
                    method,
                    self.expr_types.get(&expr.id),
                ) {
                    if matches!(self.expr_types.get(&base.id), Some(Ty::MapEntry(..))) {
                        self.collect_expr_loans(base, out, include_self_view);
                    } else {
                        self.add_place_loan(base, is_mut, expr.span, out);
                    }
                }
            }
            HirExprKind::Provide { body, .. } => {
                if let Some(t) = &body.tail {
                    self.collect_expr_loans(t, out, include_self_view);
                }
            }
            _ => {}
        }
    }

    fn register_pat_names(&mut self, pat: &HirPattern) {
        match &pat.kind {
            HirPatternKind::Binding { local, name, subpattern, .. } => {
                self.name_to_local.insert(name.clone(), *local);
                if let Some(sub) = subpattern {
                    self.register_pat_names(sub);
                }
            }
            HirPatternKind::Tuple(elems) | HirPatternKind::TupleStruct { fields: elems, .. } => {
                for e in elems {
                    self.register_pat_names(e);
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                slime_hir::HirEnumPatPayload::Unit => {}
                slime_hir::HirEnumPatPayload::Tuple(ps) => {
                    for p in ps {
                        self.register_pat_names(p);
                    }
                }
                slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(lid) = f.shorthand_local {
                            if let Some(loc) = self.hir.local(lid) {
                                self.name_to_local.insert(loc.name.clone(), lid);
                            }
                        }
                        if let Some(p) = &f.pattern {
                            self.register_pat_names(p);
                        }
                    }
                }
            },
            HirPatternKind::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        if let Some(loc) = self.hir.local(lid) {
                            self.name_to_local.insert(loc.name.clone(), lid);
                        }
                    }
                    if let Some(p) = &f.pattern {
                        self.register_pat_names(p);
                    }
                }
            }
            _ => {}
        }
    }

    fn bind_pat_loans(&mut self, pat: &HirPattern, loans: Vec<Loan>) {
        if loans.is_empty() {
            return;
        }
        match &pat.kind {
            HirPatternKind::Binding { local, subpattern, .. } => {
                let ty_holds_view = self
                    .local_types
                    .get(local)
                    .is_some_and(|t| contains_return_view_in(self.hir, t));
                if ty_holds_view {
                    self.loans_by_local.insert(*local, loans.clone());
                }
                if let Some(sub) = subpattern {
                    self.bind_pat_loans(sub, loans);
                }
            }
            HirPatternKind::Tuple(elems) | HirPatternKind::TupleStruct { fields: elems, .. } => {
                for e in elems {
                    self.bind_pat_loans(e, loans.clone());
                }
            }
            HirPatternKind::EnumShorthand { payload, .. } => match payload {
                slime_hir::HirEnumPatPayload::Unit => {}
                slime_hir::HirEnumPatPayload::Tuple(ps) => {
                    for p in ps {
                        self.bind_pat_loans(p, loans.clone());
                    }
                }
                slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                    for f in fields {
                        if let Some(lid) = f.shorthand_local {
                            if self.local_types.get(&lid).is_some_and(|t| contains_return_view_in(self.hir, t)) {
                                self.loans_by_local.insert(lid, loans.clone());
                            }
                        }
                        if let Some(p) = &f.pattern {
                            self.bind_pat_loans(p, loans.clone());
                        }
                    }
                }
            },
            HirPatternKind::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        if self.local_types.get(&lid).is_some_and(|t| contains_return_view_in(self.hir, t)) {
                            self.loans_by_local.insert(lid, loans.clone());
                        }
                    }
                    if let Some(p) = &f.pattern {
                        self.bind_pat_loans(p, loans.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn collect_let_loans(&mut self, pattern: &HirPattern, init: &HirExpr) {
        if let (HirPatternKind::Tuple(ps), HirExprKind::Tuple(es)) = (&pattern.kind, &init.kind) {
            if ps.len() == es.len() {
                for (p, e) in ps.iter().zip(es.iter()) {
                    let loans = self.loans_for_init(e);
                    self.bind_pat_loans(p, loans);
                }
                return;
            }
        }
        if let (HirPatternKind::Tuple(ps), HirExprKind::Path { res: Resolution::Local(src), .. }) =
            (&pattern.kind, &init.kind)
        {
            if let Some(per_elem) = self.tuple_loans_by_local.get(src).cloned() {
                if ps.len() == per_elem.len() {
                    for (p, loans) in ps.iter().zip(per_elem) {
                        self.bind_pat_loans(p, loans);
                    }
                    return;
                }
            }
        }
        if let (HirPatternKind::Binding { local, .. }, HirExprKind::Tuple(es)) =
            (&pattern.kind, &init.kind)
        {
            let per_elem: Vec<Vec<Loan>> = es.iter().map(|e| self.loans_for_init(e)).collect();
            if per_elem.iter().any(|ls| !ls.is_empty()) {
                let mut union = Vec::new();
                for ls in &per_elem {
                    for l in ls {
                        Self::push_loan(&mut union, l.clone());
                    }
                }
                self.tuple_loans_by_local.insert(*local, per_elem);
                self.loans_by_local.insert(*local, union);
                return;
            }
        }
        let loans = self.loans_for_init(init);
        self.bind_pat_loans(pattern, loans);
    }

    fn loans_for_init(&self, init: &HirExpr) -> Vec<Loan> {
        let mut loans = self.expr_loans(init);
        if loans.is_empty() {
            if let Some(init_ty) = self.expr_types.get(&init.id) {
                if matches!(init_ty, Ty::View(_) | Ty::MutView(_)) {
                    self.add_place_loan(
                        init,
                        matches!(init_ty, Ty::MutView(_)),
                        init.span,
                        &mut loans,
                    );
                } else if contains_return_view_in(self.hir, init_ty) && !matches!(init.kind, HirExprKind::Literal(_)) {
                    self.add_place_loan(init, contains_mut_view(init_ty), init.span, &mut loans);
                }
            }
        }
        loans
    }

    fn collect_block(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    pattern,
                    from_sources,
                    init,
                    else_branch,
                    ..
                } => {
                    self.collect_expr(init);
                    self.collect_let_loans(pattern, init);
                    if let HirPatternKind::Binding { local, name, .. } = &pattern.kind {
                        if !from_sources.is_empty() {
                            let mut allowed = Vec::new();
                            for src_name in from_sources {
                                let Some(&src_lid) = self.name_to_local.get(src_name) else {
                                    self.diags.push(
                                        Diagnostic::error(format!(
                                            "unknown binding `{src_name}` in `from` clause of `{name}`"
                                        ))
                                        .with_code("E0409")
                                        .with_primary(stmt.span, "no binding in scope with this name"),
                                    );
                                    continue;
                                };
                                allowed.push(src_lid);
                                let entry = self.loans_by_local.entry(*local).or_default();
                                Self::push_loan(
                                    entry,
                                    Loan {
                                        owner: src_lid,
                                        fields: Vec::new(),
                                        mutable: false,
                                        origin: stmt.span,
                                    },
                                );
                            }
                            self.from_constraints.insert(*local, allowed);
                        }
                        self.name_to_local.insert(name.clone(), *local);
                    }
                    if let Some(eb) = else_branch {
                        self.collect_block(eb);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.collect_expr(target);
                    self.collect_expr(value);
                    if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(lid),
                    } = &target.kind
                    {
                        if segments.len() == 1
                            && self.local_types.get(lid).is_some_and(contains_return_view)
                        {
                            let new_loans = self.loans_for_init(value);
                            if !new_loans.is_empty() {
                                let entry = self.loans_by_local.entry(*lid).or_default();
                                for l in new_loans {
                                    Self::push_loan(entry, l);
                                }
                            }
                        }
                    }
                }
                HirStmtKind::Expr { expr, .. } => self.collect_expr(expr),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.collect_expr(tail);
        }
    }

    fn collect_expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::Block(b)
            | HirExprKind::Loop(b)
            | HirExprKind::Provide { body: b, .. }
            | HirExprKind::ComptimeFor { body: b, .. } => {
                self.collect_block(b);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.collect_expr(cond);
                self.collect_block(then_branch);
                if let Some(e) = else_branch {
                    self.collect_expr(e);
                }
            }
            HirExprKind::While { cond, body } => {
                self.collect_expr(cond);
                self.collect_block(body);
            }
            HirExprKind::For { binders, iter, body, .. } => {
                self.collect_expr(iter);
                let saved = self.name_to_local.clone();
                for (_, pat) in binders {
                    self.register_pat_names(pat);
                }
                self.collect_block(body);
                self.name_to_local = saved;
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.collect_expr(scrutinee);
                let sc_loans = self.expr_loans(scrutinee);
                for arm in arms {
                    let saved = self.name_to_local.clone();
                    self.register_pat_names(&arm.pattern);
                    self.bind_pat_loans(&arm.pattern, sc_loans.clone());
                    if let Some(g) = &arm.guard {
                        self.collect_expr(g);
                    }
                    self.collect_expr(&arm.body);
                    self.name_to_local = saved;
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                self.collect_expr(callee);
                for a in args {
                    self.collect_expr(&a.value);
                }
                self.check_call_participants_conflicts(None, args, expr.span);
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                self.collect_expr(base);
                for a in args {
                    self.collect_expr(&a.value);
                }
                let base_is_mut = self.mut_access_exprs.contains(&base.id)
                    || resolve_method_def(
                        self.hir,
                        base,
                        method,
                        expr.id,
                        self.expr_types,
                        self.call_trait_ids,
                    )
                    .and_then(|mid| self.fn_sigs.get(&mid))
                    .is_some_and(|sig| {
                        sig.params
                            .first()
                            .is_some_and(|p| matches!(p.1, ParamMode::Mut | ParamMode::Take))
                    });
                self.check_call_participants_conflicts(Some((base, base_is_mut)), args, expr.span);
                if method == "push" && args.len() == 1 {
                    let elem_has_view = match self.expr_types.get(&base.id) {
                        Some(Ty::VecList(e)) => contains_return_view_in(self.hir, e),
                        Some(Ty::MutView(inner)) => matches!(
                            inner.as_ref(),
                            Ty::VecList(e) if contains_return_view_in(self.hir, e)
                        ),
                        _ => false,
                    };
                    if elem_has_view {
                        if let Some((out_lid, _)) = extract_place_path(base) {
                            let item_loans = self.expr_loans(&args[0].value);
                            if let Some(allowed) = self.from_constraints.get(&out_lid).cloned() {
                                for l in &item_loans {
                                    if !allowed.contains(&l.owner) {
                                        let src_name = self.hir.local(l.owner).map_or("?", |loc| loc.name.as_str());
                                        let out_name = self.hir.local(out_lid).map_or("?", |loc| loc.name.as_str());
                                        self.diags.push(
                                            Diagnostic::error(format!(
                                                "value pushed into `{out_name}` borrows from `{src_name}`, which is not listed in its `from` clause"
                                            ))
                                            .with_code("E0409")
                                            .with_primary(args[0].span, "loan source not permitted by `from`"),
                                        );
                                    }
                                }
                            }
                            if !item_loans.is_empty() {
                                let entry = self.loans_by_local.entry(out_lid).or_default();
                                for l in item_loans {
                                    Self::push_loan(entry, l);
                                }
                            }
                        }
                    }
                }
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.collect_expr(lhs);
                self.collect_expr(rhs);
            }
            HirExprKind::Closure { params, body: e, .. } => {
                let saved = self.name_to_local.clone();
                for (_, pat, _) in params {
                    self.register_pat_names(pat);
                }
                self.collect_expr(e);
                self.name_to_local = saved;
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break(Some(e)) => self.collect_expr(e),
            HirExprKind::Index { base, index } => {
                self.collect_expr(base);
                self.collect_expr(index);
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.collect_expr(e);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_expr(e);
                }
                if let Some(r) = rest {
                    self.collect_expr(r);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_expr(k);
                    self.collect_expr(v);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.collect_expr(value);
                self.collect_expr(count);
            }
            _ => {}
        }
    }

    fn check_call_participants_conflicts(
        &mut self,
        receiver: Option<(&HirExpr, bool)>,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let mut participants: Vec<(&HirExpr, bool, Span, Vec<Loan>)> = Vec::new();
        if let Some((base, is_mut)) = receiver {
            participants.push((base, is_mut, base.span, self.expr_loans(base)));
        }
        for a in args {
            let is_mut = matches!(a.mode, ArgMode::Mut | ArgMode::Take);
            participants.push((&a.value, is_mut, a.span, self.expr_loans(&a.value)));
        }
        for i in 0..participants.len() {
            for j in (i + 1)..participants.len() {
                let (expr_i, mut_i, span_i, ref loans_i) = participants[i];
                let (expr_j, mut_j, span_j, ref loans_j) = participants[j];
                let mut found = false;

                // 1. Loan-vs-loan conflict (covers call-vs-call and view-vs-call).
                for li in loans_i {
                    for lj in loans_j {
                        if li.owner == lj.owner
                            && paths_overlap(&li.fields, &lj.fields)
                            && (li.mutable || lj.mutable)
                        {
                            self.emit_call_alias_diag(li.owner, span_j, span_i, call_span);
                            found = true;
                            break;
                        }
                    }
                    if found {
                        break;
                    }
                }
                if found {
                    continue;
                }

                // 2. Loan-vs-place conflict (covers receiver/arg aliasing a returned view).
                if let Some((root, fields)) = extract_place_path(expr_j) {
                    if loans_i
                        .iter()
                        .any(|l| l.owner == root && paths_overlap(&l.fields, &fields) && (mut_j || l.mutable))
                    {
                        self.emit_call_alias_diag(root, span_j, span_i, call_span);
                        continue;
                    }
                }
                if let Some((root, fields)) = extract_place_path(expr_i) {
                    if loans_j
                        .iter()
                        .any(|l| l.owner == root && paths_overlap(&l.fields, &fields) && (mut_i || l.mutable))
                    {
                        self.emit_call_alias_diag(root, span_i, span_j, call_span);
                    }
                }
            }
        }
    }

    fn emit_call_alias_diag(
        &mut self,
        owner: LocalId,
        conflict_span: Span,
        loan_span: Span,
        call_span: Span,
    ) {
        let owner_name = self.hir.local(owner).map_or("?", |l| l.name.as_str());
        self.diags.push(
            Diagnostic::error(format!(
                "cannot alias `{owner_name}` with a returned view of `{owner_name}` in the same call"
            ))
            .with_code("E0404")
            .with_primary(conflict_span, "conflicting access to borrowed owner")
            .with_secondary(loan_span, "returned view borrows the same owner here")
            .with_secondary(call_span, "overlapping borrows in call"),
        );
    }

    fn check_access_against_live(
        &mut self,
        owner: LocalId,
        fields: &[String],
        span: Span,
        is_mut: bool,
        live: &HashSet<LocalId>,
    ) {
        let mut holders: Vec<LocalId> = live.iter().copied().collect();
        holders.sort_by_key(|l| l.0);
        for holder in holders {
            if holder == owner {
                continue;
            }
            let Some(loans) = self.loans_by_local.get(&holder) else {
                continue;
            };
            for loan in loans {
                if loan.owner == owner && paths_overlap(&loan.fields, fields) && (is_mut || loan.mutable) {
                    if !self.emitted.insert((holder.0, span.start, span.end)) {
                        return;
                    }
                    let holder_name = self.hir.local(holder).map_or("view", |l| l.name.as_str());
                    let owner_name = self.hir.local(owner).map_or("?", |l| l.name.as_str());
                    let (verb, kind) = match (is_mut, loan.mutable) {
                        (true, true) => ("mutate", "mutable view"),
                        (true, false) => ("mutate", "borrowed view"),
                        (false, true) => ("read", "mutable view"),
                        (false, false) => continue,
                    };
                    self.diags.push(
                        Diagnostic::error(format!(
                            "cannot {verb} `{owner_name}` while `{holder_name}` holds an active {kind} of `{owner_name}`"
                        ))
                        .with_code("E0404")
                        .with_primary(span, format!("conflicting access to `{owner_name}` while `{holder_name}` is still live"))
                        .with_secondary(loan.origin, format!("`{owner_name}` borrowed by `{holder_name}` here"))
                        .with_help(format!("finish using `{holder_name}` before modifying or reading `{owner_name}`")),
                    );
                    return;
                }
            }
        }
    }

    fn walk_block(&mut self, block: &HirBlock, live: &mut HashSet<LocalId>, emit: bool) {
        if let Some(tail) = &block.tail {
            self.walk_expr(tail, live, emit);
        }
        for stmt in block.stmts.iter().rev() {
            self.walk_stmt(stmt, live, emit);
        }
    }

    fn walk_stmt(&mut self, stmt: &HirStmt, live: &mut HashSet<LocalId>, emit: bool) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                let mut bound = HashSet::new();
                collect_pat_locals(pattern, &mut bound);
                for lid in bound {
                    live.remove(&lid);
                }
                if let Some(eb) = else_branch {
                    let mut elive = live.clone();
                    self.walk_block(eb, &mut elive, emit);
                    live.extend(elive);
                }
                self.walk_expr(init, live, emit);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if emit {
                    if let Some((root, fields)) = extract_place_path(target) {
                        self.check_access_against_live(root, &fields, target.span, true, live);
                    }
                }
                self.walk_target_indices(target, live, emit);
                self.walk_expr(value, live, emit);
            }
            HirStmtKind::Expr { expr, .. } => self.walk_expr(expr, live, emit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    fn walk_target_indices(&mut self, target: &HirExpr, live: &mut HashSet<LocalId>, emit: bool) {
        match &target.kind {
            HirExprKind::Field { base, .. } => {
                if let Some((root, _)) = extract_place_path(base) {
                    if self.loans_by_local.contains_key(&root) {
                        live.insert(root);
                    }
                }
                self.walk_target_indices(base, live, emit);
            }
            HirExprKind::Index { base, index } => {
                if let Some((root, _)) = extract_place_path(base) {
                    if self.loans_by_local.contains_key(&root) {
                        live.insert(root);
                    }
                }
                self.walk_expr(index, live, emit);
                self.walk_target_indices(base, live, emit);
            }
            _ => {}
        }
    }

    fn walk_expr(&mut self, expr: &HirExpr, live: &mut HashSet<LocalId>, emit: bool) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if emit {
                    let is_mut = self.mut_access_exprs.contains(&expr.id);
                    self.check_access_against_live(*lid, &[], expr.span, is_mut, live);
                }
                if self.loans_by_local.contains_key(lid) {
                    live.insert(*lid);
                }
            }
            HirExprKind::Field { .. } => {
                if let Some((root, fields)) = extract_place_path(expr) {
                    if emit {
                        let is_mut = self.mut_access_exprs.contains(&expr.id);
                        self.check_access_against_live(root, &fields, expr.span, is_mut, live);
                    }
                    if self.loans_by_local.contains_key(&root) {
                        live.insert(root);
                    }
                    return;
                }
                if let HirExprKind::Field { base, .. } = &expr.kind {
                    self.walk_expr(base, live, emit);
                }
            }
            HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => {
                self.walk_block(b, live, emit);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let mut then_live = live.clone();
                self.walk_block(then_branch, &mut then_live, emit);
                let mut else_live = live.clone();
                if let Some(e) = else_branch {
                    self.walk_expr(e, &mut else_live, emit);
                }
                *live = then_live;
                live.extend(else_live);
                self.walk_expr(cond, live, emit);
            }
            HirExprKind::Match { scrutinee, arms } => {
                let mut joined = HashSet::new();
                for arm in arms {
                    let mut arm_live = live.clone();
                    self.walk_expr(&arm.body, &mut arm_live, emit);
                    if let Some(g) = &arm.guard {
                        self.walk_expr(g, &mut arm_live, emit);
                    }
                    let mut bound = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut bound);
                    for lid in bound {
                        arm_live.remove(&lid);
                    }
                    joined.extend(arm_live);
                }
                *live = joined;
                self.walk_expr(scrutinee, live, emit);
            }
            HirExprKind::Loop(body) => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                }
                *live = loop_live;
            }
            HirExprKind::While { cond, body } => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    self.walk_expr(cond, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                    self.walk_expr(cond, &mut loop_live, true);
                }
                *live = loop_live;
            }
            HirExprKind::For { iter, body, .. } => {
                let mut loop_live = live.clone();
                loop {
                    let prev = loop_live.clone();
                    self.walk_block(body, &mut loop_live, false);
                    loop_live.extend(live.iter().copied());
                    if loop_live == prev {
                        break;
                    }
                }
                if emit {
                    self.walk_block(body, &mut loop_live, true);
                }
                *live = loop_live;
                self.walk_expr(iter, live, emit);
            }
            HirExprKind::Call { callee, args, .. } => {
                for a in args.iter().rev() {
                    if emit && matches!(a.mode, ArgMode::Mut | ArgMode::Take) {
                        if let Some((root, fields)) = extract_place_path(&a.value) {
                            self.check_access_against_live(root, &fields, a.span, true, live);
                        }
                    }
                    self.walk_expr(&a.value, live, emit);
                }
                self.walk_expr(callee, live, emit);
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                for a in args.iter().rev() {
                    if emit && matches!(a.mode, ArgMode::Mut | ArgMode::Take) {
                        if let Some((root, fields)) = extract_place_path(&a.value) {
                            self.check_access_against_live(root, &fields, a.span, true, live);
                        }
                    }
                    self.walk_expr(&a.value, live, emit);
                }
                let base_is_mut = self.mut_access_exprs.contains(&base.id)
                    || resolve_method_def(
                        self.hir,
                        base,
                        method,
                        expr.id,
                        self.expr_types,
                        self.call_trait_ids,
                    )
                    .and_then(|mid| self.fn_sigs.get(&mid))
                    .is_some_and(|sig| sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut));
                if emit && base_is_mut {
                    if let Some((root, fields)) = extract_place_path(base) {
                        self.check_access_against_live(root, &fields, base.span, true, live);
                    }
                }
                self.walk_expr(base, live, emit);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.walk_expr(rhs, live, emit);
                self.walk_expr(lhs, live, emit);
            }
            HirExprKind::Index { base, index } => {
                self.walk_expr(index, live, emit);
                self.walk_expr(base, live, emit);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Closure { body: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break(Some(e)) => self.walk_expr(e, live, emit),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es.iter().rev() {
                    self.walk_expr(e, live, emit);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                if let Some(r) = rest {
                    self.walk_expr(r, live, emit);
                }
                for (_, e, _) in fields.iter().rev() {
                    self.walk_expr(e, live, emit);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries.iter().rev() {
                    self.walk_expr(v, live, emit);
                    self.walk_expr(k, live, emit);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.walk_expr(count, live, emit);
                self.walk_expr(value, live, emit);
            }
            _ => {}
        }
    }
}

fn collect_pat_locals(pat: &HirPattern, out: &mut HashSet<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            out.insert(*local);
            if let Some(sub) = subpattern {
                collect_pat_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::TupleStruct { fields: ps, .. } => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            slime_hir::HirEnumPatPayload::Unit => {}
            slime_hir::HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            slime_hir::HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        out.insert(lid);
                    }
                    if let Some(p) = &f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(lid) = f.shorthand_local {
                    out.insert(lid);
                }
                if let Some(p) = &f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        _ => {}
    }
}
