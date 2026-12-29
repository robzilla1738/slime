//! Lifetime-free returned views (`view T`, `mut T`, contextual `from`),
//! compact return-loan bitmasks, escape/mutability validation, and NLL caller loan checking.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirParam, HirPattern,
    HirPatternKind, HirStmt, HirStmtKind, LocalId, Resolution,
};
use slime_syntax::ast::{ArgMode, AssignOp, Literal, ParamMode};

use crate::checker::{
    loan_flow, resolve_hir_type, view_fields, BorrowedViewInfo, ClosureCaptures, FnSigInfo,
    PlacePath, PlaceProj,
};
use crate::ty::{subst_ty, Ty};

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
pub(super) fn call_arg_param_indices(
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

fn contains_return_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::ColumnsView { .. } | Ty::MapEntry(..) | Ty::DynTrait(_) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Box(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) => false,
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

fn contains_mut_view_inner(
    hir: Option<&slime_hir::HirModule>,
    ty: &Ty,
    visiting: &mut HashSet<DefId>,
) -> bool {
    match ty {
        Ty::MutView(_) | Ty::MapEntry(..) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Box(_) | Ty::DynTrait(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) => false,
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
pub(super) fn type_stores_view_loans(hir: &slime_hir::HirModule, ty: &Ty) -> bool {
    match ty {
        Ty::View(inner) | Ty::MutView(inner) => type_stores_view_loans(hir, inner),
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
        Ty::Named(id, args) => hir.structs.get(id).is_some_and(|s| {
            s.is_view
                && s.fields.iter().any(|f| {
                    let mut fty = resolve_hir_type(hir, &f.ty);
                    if !args.is_empty() {
                        fty = subst_ty(&fty, args);
                    }
                    contains_return_view_in(hir, &fty)
                })
        }),
        _ => false,
    }
}

/// The place expression without following call receivers.
pub(super) fn place_path_from_expr(expr: &HirExpr) -> Option<PlacePath> {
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
pub(super) fn type_is_view_alias(ty: &Ty) -> bool {
    match ty {
        Ty::View(_) | Ty::MutView(_) | Ty::Slice(_) | Ty::MapEntry(..) => true,
        Ty::Option(inner) => type_is_view_alias(inner),
        Ty::Result(ok, err) => type_is_view_alias(ok) || type_is_view_alias(err),
        _ => false,
    }
}

fn expand_storage_place(
    place: PlacePath,
    views: &HashMap<LocalId, BorrowedViewInfo>,
    visited: &mut HashSet<LocalId>,
    out: &mut Vec<PlacePath>,
) {
    if !out
        .iter()
        .any(|p| p.root == place.root && p.projs == place.projs)
    {
        out.push(place.clone());
    }
    let root = place.root;
    let alias_sources = views
        .get(&root)
        .map(|view| view.view_aliases.clone())
        .unwrap_or_default();
    if alias_sources.is_empty() || !visited.insert(root) {
        return;
    }
    for source in alias_sources {
        if source.root == root {
            continue;
        }
        let mut backing = source;
        backing.projs.extend(place.projs.iter().cloned());
        expand_storage_place(backing, views, visited, out);
    }
    visited.remove(&root);
}

fn peel_field_index_projections(expr: &HirExpr) -> (Vec<PlaceProj>, &HirExpr) {
    let mut projs = Vec::new();
    let mut base = expr;
    loop {
        match &base.kind {
            HirExprKind::Field {
                base: inner, field, ..
            } => {
                projs.push(PlaceProj::Field(field.clone()));
                base = inner;
            }
            HirExprKind::Index {
                base: inner, index, ..
            } => {
                projs.push(PlaceProj::from_index(index));
                base = inner;
            }
            _ => break,
        }
    }
    projs.reverse();
    (projs, base)
}

fn append_projected(
    places: Vec<PlacePath>,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    for mut place in places {
        place.projs.extend(projections.iter().cloned());
        if !out.contains(&place) {
            out.push(place);
        }
    }
}

pub(super) fn callee_resolution(mut callee: &HirExpr) -> Option<&Resolution> {
    loop {
        match &callee.kind {
            HirExprKind::TypeApply { expr, .. } => callee = expr,
            HirExprKind::Path { res, .. } => return Some(res),
            _ => return None,
        }
    }
}

struct StoragePlaceCtx<'a> {
    hir: &'a slime_hir::HirModule,
    expr_types: &'a crate::checker::HirIdMap<Ty>,
    fn_sigs: &'a HashMap<DefId, FnSigInfo>,
    call_trait_ids: &'a crate::checker::HirIdMap<DefId>,
    views: &'a HashMap<LocalId, BorrowedViewInfo>,
}

fn collect_loop_break_values(
    ctx: &StoragePlaceCtx<'_>,
    block: &HirBlock,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. } = &stmt.kind {
            collect_break_expr(ctx, expr, projections, out);
        }
    }
    if let Some(tail) = &block.tail {
        collect_break_expr(ctx, tail, projections, out);
    }
}

fn collect_break_expr(
    ctx: &StoragePlaceCtx<'_>,
    expr: &HirExpr,
    projections: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    match &expr.kind {
        HirExprKind::Break(Some(value)) => {
            collect_storage_place_paths(ctx, value, projections, out);
        }
        HirExprKind::Block(block) => collect_loop_break_values(ctx, block, projections, out),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_loop_break_values(ctx, then_branch, projections, out);
            if let Some(other) = else_branch {
                collect_break_expr(ctx, other, projections, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_break_expr(ctx, &arm.body, projections, out);
            }
        }
        // Nested loops and closures own their break/return edges.
        HirExprKind::Loop(_)
        | HirExprKind::For { .. }
        | HirExprKind::While { .. }
        | HirExprKind::Closure { .. } => {}
        _ => {}
    }
}

fn collect_storage_place_paths(
    ctx: &StoragePlaceCtx<'_>,
    expr: &HirExpr,
    trailing: &[PlaceProj],
    out: &mut Vec<PlacePath>,
) {
    let (mut projections, base) = peel_field_index_projections(expr);
    projections.extend_from_slice(trailing);
    match &base.kind {
        HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } if segments.len() == 1 => {
            let mut place = PlacePath::local(*lid);
            place.projs = projections;
            expand_storage_place(place, ctx.views, &mut HashSet::new(), out);
        }
        HirExprKind::Call { callee, args, .. } => {
            let mut places = Vec::new();
            match callee_resolution(callee) {
                Some(Resolution::Builtin(
                    BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                )) => {
                    if let Some(arg) = args.first() {
                        collect_storage_place_paths(ctx, &arg.value, &[], &mut places);
                    }
                }
                Some(Resolution::Def(did)) => {
                    if let Some(sig) = ctx.fn_sigs.get(did) {
                        for (arg_index, param_index) in
                            call_arg_param_indices(sig, false, args)
                        {
                            if sig.return_loans.borrows_param(param_index) {
                                collect_storage_place_paths(
                                    ctx,
                                    &args[arg_index].value,
                                    &[],
                                    &mut places,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
            append_projected(places, &projections, out);
        }
        HirExprKind::MethodCall {
            base: receiver,
            method,
            args,
            ..
        } => {
            if matches!(
                method.as_str(),
                "get_mut" | "get" | "first_mut" | "first" | "last_mut" | "last"
            ) {
                let projection = match method.as_str() {
                    "get_mut" | "get" => args
                        .first()
                        .map(|arg| PlaceProj::from_index(&arg.value)),
                    "first_mut" | "first" => Some(PlaceProj::Index(Some(0))),
                    "last_mut" | "last" => Some(PlaceProj::Index(None)),
                    _ => None,
                };
                let mut places = Vec::new();
                collect_storage_place_paths(ctx, receiver, &[], &mut places);
                if let Some(projection) = projection {
                    for place in &mut places {
                        place.projs.push(projection.clone());
                    }
                }
                append_projected(places, &projections, out);
            } else if matches!(
                method.as_str(),
                "entry" | "or_insert" | "or_insert_with" | "as_mut_slice"
            ) {
                let mut places = Vec::new();
                collect_storage_place_paths(ctx, receiver, &[], &mut places);
                append_projected(places, &projections, out);
            } else {
                let mut places = Vec::new();
                let sig = resolve_method_def(
                    ctx.hir,
                    receiver,
                    method,
                    base.id,
                    ctx.expr_types,
                    ctx.call_trait_ids,
                )
                .and_then(|mid| ctx.fn_sigs.get(&mid));
                if let Some(sig) = sig.filter(|sig| !sig.return_loans.is_empty()) {
                    if sig.return_loans.borrows_param(0) {
                        collect_storage_place_paths(ctx, receiver, &[], &mut places);
                    }
                    for (arg_index, param_index) in call_arg_param_indices(sig, true, args) {
                        if sig.return_loans.borrows_param(param_index) {
                            collect_storage_place_paths(
                                ctx,
                                &args[arg_index].value,
                                &[],
                                &mut places,
                            );
                        }
                    }
                } else if ctx
                    .expr_types
                    .get(&base.id)
                    .is_some_and(type_is_view_alias)
                {
                    collect_storage_place_paths(ctx, receiver, &[], &mut places);
                }
                append_projected(places, &projections, out);
            }
        }
        HirExprKind::Try(inner) | HirExprKind::TypeApply { expr: inner, .. } => {
            collect_storage_place_paths(ctx, inner, &projections, out);
        }
        HirExprKind::Block(block) => {
            if let Some(tail) = &block.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            if let Some(tail) = &then_branch.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
            if let Some(other) = else_branch {
                collect_storage_place_paths(ctx, other, &projections, out);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                collect_storage_place_paths(ctx, &arm.body, &projections, out);
            }
        }
        HirExprKind::Loop(block) => {
            collect_loop_break_values(ctx, block, &projections, out);
        }
        HirExprKind::ComptimeFor { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        HirExprKind::Provide { body, .. } => {
            if let Some(tail) = &body.tail {
                collect_storage_place_paths(ctx, tail, &projections, out);
            }
        }
        _ => {}
    }
}

/// Resolve every storage destination a store operation writes through,
/// including backing containers reached through mutable view/view-slice aliases,
/// projections over method- or helper-returned views, and map-entry receivers.
pub(super) fn storage_place_paths(
    hir: &slime_hir::HirModule,
    expr: &HirExpr,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    views: &HashMap<LocalId, BorrowedViewInfo>,
) -> Vec<PlacePath> {
    let ctx = StoragePlaceCtx {
        hir,
        expr_types,
        fn_sigs,
        call_trait_ids,
        views,
    };
    let mut out = Vec::new();
    collect_storage_place_paths(&ctx, expr, &[], &mut out);
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StorageValueRef {
    Receiver,
    Arg(usize),
}

#[derive(Clone, Debug)]
pub(super) struct StorageEffect {
    pub target: StorageValueRef,
    pub sources: Vec<StorageValueRef>,
}

/// Derive storage effects from a call signature: a mutable parameter whose
/// type can keep views receives the loans carried by view arguments.
pub(super) fn signature_storage_effects(
    hir: &slime_hir::HirModule,
    sig: &FnSigInfo,
    skip_self: bool,
    receiver: Option<&HirExpr>,
    args: &[HirCallArg],
    expr_types: &crate::checker::HirIdMap<Ty>,
) -> Vec<StorageEffect> {
    let bound: Vec<(usize, usize, ParamMode)> = call_arg_param_indices(sig, skip_self, args)
        .into_iter()
        .map(|(ai, pidx)| (ai, pidx, sig.params[pidx].1))
        .collect();
    let mut targets: Vec<StorageValueRef> = Vec::new();
    if skip_self && !sig.params.is_empty() && sig.params[0].1 == ParamMode::Mut {
        if let Some(base) = receiver {
            if expr_types
                .get(&base.id)
                .is_some_and(|ty| type_stores_view_loans(hir, ty))
            {
                targets.push(StorageValueRef::Receiver);
            }
        }
    }
    for &(ai, _, mode) in &bound {
        if mode == ParamMode::Mut
            && expr_types
                .get(&args[ai].value.id)
                .is_some_and(|ty| type_stores_view_loans(hir, ty))
        {
            targets.push(StorageValueRef::Arg(ai));
        }
    }
    if targets.is_empty() {
        return Vec::new();
    }
    let carries_loan = |ty: &Ty| {
        contains_return_view_in(hir, ty) || (!ty.is_copy(hir) && !matches!(ty, Ty::Error | Ty::Never))
    };
    let mut sources: Vec<StorageValueRef> = Vec::new();
    if skip_self {
        if let Some(base) = receiver {
            if expr_types.get(&base.id).is_some_and(carries_loan) {
                sources.push(StorageValueRef::Receiver);
            }
        }
    }
    for (ai, arg) in args.iter().enumerate() {
        if expr_types
            .get(&arg.value.id)
            .is_some_and(carries_loan)
        {
            sources.push(StorageValueRef::Arg(ai));
        }
    }
    let mut effects = Vec::new();
    for target in targets {
        let sources: Vec<_> = sources
            .iter()
            .filter(|source| **source != target)
            .cloned()
            .collect();
        if !sources.is_empty() {
            effects.push(StorageEffect { target, sources });
        }
    }
    effects
}

/// Arguments written into the receiver's storage by built-in methods.
pub(super) fn builtin_stored_args(receiver: &Ty, method: &str, arity: usize) -> Vec<usize> {
    let receiver = match receiver {
        Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
        other => other,
    };
    let slots: &[usize] = match (receiver, method) {
        (Ty::VecList(_), "push") => &[0],
        (Ty::VecList(_), "insert") => &[1],
        (Ty::Map(..), "insert") => &[0, 1],
        (Ty::Map(..), "entry") => &[0],
        (Ty::Set(_), "insert") => &[0],
        (Ty::MapEntry(..), "or_insert") => &[0],
        (Ty::Columns(_), "push" | "try_push") => &[0],
        (Ty::Columns(_), "set") => &[1],
        (Ty::Table(_), "insert" | "try_insert") => &[0],
        _ => &[],
    };
    slots.iter().copied().filter(|&i| i < arity).collect()
}

/// Visit every `break value` belonging directly to the enclosing loop, not
/// nested loops or closures.
pub(super) fn for_each_loop_break_block<'a>(
    block: &'a HirBlock,
    visit: &mut impl FnMut(&'a HirExpr),
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                init, else_branch, ..
            } => {
                for_each_loop_break_expr(init, visit);
                if let Some(eb) = else_branch {
                    for_each_loop_break_block(eb, visit);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                for_each_loop_break_expr(target, visit);
                for_each_loop_break_expr(value, visit);
            }
            HirStmtKind::Expr { expr, .. } => for_each_loop_break_expr(expr, visit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        for_each_loop_break_expr(tail, visit);
    }
}

pub(super) fn for_each_loop_break_expr<'a>(expr: &'a HirExpr, visit: &mut impl FnMut(&'a HirExpr)) {
    match &expr.kind {
        HirExprKind::Break(Some(value)) => visit(value),
        HirExprKind::Block(b) | HirExprKind::ComptimeFor { body: b, .. } => {
            for_each_loop_break_block(b, visit);
        }
        // Nested loops own their breaks. Closures cannot break across calls.
        HirExprKind::Loop(_)
        | HirExprKind::While { .. }
        | HirExprKind::For { .. }
        | HirExprKind::Closure { .. } => {}
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            for_each_loop_break_expr(cond, visit);
            for_each_loop_break_block(then_branch, visit);
            if let Some(e) = else_branch {
                for_each_loop_break_expr(e, visit);
            }
        }
        HirExprKind::Match { scrutinee, arms } => {
            for_each_loop_break_expr(scrutinee, visit);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    for_each_loop_break_expr(g, visit);
                }
                for_each_loop_break_expr(&arm.body, visit);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            for_each_loop_break_expr(callee, visit);
            for arg in args {
                for_each_loop_break_expr(&arg.value, visit);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            for_each_loop_break_expr(base, visit);
            for arg in args {
                for_each_loop_break_expr(&arg.value, visit);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            for_each_loop_break_expr(lhs, visit);
            for_each_loop_break_expr(rhs, visit);
        }
        HirExprKind::Unary { expr, .. }
        | HirExprKind::Try(expr)
        | HirExprKind::Field { base: expr, .. }
        | HirExprKind::FieldProject { base: expr, .. }
        | HirExprKind::TypeApply { expr, .. }
        | HirExprKind::Return(Some(expr)) => for_each_loop_break_expr(expr, visit),
        HirExprKind::Index { base, index } => {
            for_each_loop_break_expr(base, visit);
            for_each_loop_break_expr(index, visit);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                for_each_loop_break_expr(e, visit);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                for_each_loop_break_expr(e, visit);
            }
            if let Some(r) = rest {
                for_each_loop_break_expr(r, visit);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                for_each_loop_break_expr(k, visit);
                for_each_loop_break_expr(v, visit);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            for_each_loop_break_expr(value, visit);
            for_each_loop_break_expr(count, visit);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                for_each_loop_break_expr(p, visit);
            }
            for_each_loop_break_block(body, visit);
        }
        HirExprKind::Assert { cond, message } => {
            for_each_loop_break_expr(cond, visit);
            if let Some(m) = message {
                for_each_loop_break_expr(m, visit);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    for_each_loop_break_expr(expr, visit);
                }
            }
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                for_each_loop_break_expr(s, visit);
            }
            if let Some(e) = end {
                for_each_loop_break_expr(e, visit);
            }
        }
        HirExprKind::EnumShorthand { args, .. } => {
            if let Some(args) = args {
                for arg in args {
                    for_each_loop_break_expr(&arg.value, visit);
                }
            }
        }
        HirExprKind::Literal(_)
        | HirExprKind::Path { .. }
        | HirExprKind::Return(None)
        | HirExprKind::Break(None)
        | HirExprKind::Continue
        | HirExprKind::Error => {}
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
pub(super) fn check_return_view_expr(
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
            if !contains_mut_view(t) {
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
    borrowed_views: &HashMap<LocalId, BorrowedViewInfo>,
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
        HirExprKind::Loop(body) => {
            let mut values = Vec::new();
            for_each_loop_break_block(body, &mut |value| values.push(value));
            for value in values {
                collect_expr_view_origins(hir, value, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
            }
        }
        HirExprKind::Break(Some(value)) => {
            collect_expr_view_origins(hir, value, expected_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if let Some(owners) = borrowed_views.get(lid) {
                for source in &owners.sources {
                    out.push((source.root, expr.span));
                }
            } else {
                out.push((*lid, expr.span));
            }
        }
        HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
            if let Some((local, path)) = view_fields::field_path(expr) {
                if let Some(view) = borrowed_views.get(&local).filter(|v| !v.fields.is_empty()) {
                    for field in &view.fields {
                        if view_fields::overlaps(&field.path, &path) {
                            out.extend(field.sources.iter().map(|s| (s.root, expr.span)));
                        }
                    }
                    return;
                }
            }
            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
        }
        HirExprKind::Try(base)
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
            if let Some(resolution) = callee_resolution(callee) {
                match resolution {
                    Resolution::Builtin(
                        sym @ (BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err),
                    ) => {
                        if let Some(arg) = args.first() {
                            let inner_ty = match (sym, expected_ty) {
                                (BuiltinSym::Some, Some(Ty::Option(t))) => Some(t.as_ref()),
                                (BuiltinSym::Ok, Some(Ty::Result(ok, _))) => Some(ok.as_ref()),
                                (BuiltinSym::Err, Some(Ty::Result(_, err))) => Some(err.as_ref()),
                                _ => None,
                            };
                            if inner_ty.is_some_and(contains_return_view)
                                || (inner_ty.is_none()
                                    && expr_types
                                        .get(&arg.value.id)
                                        .map_or(true, contains_return_view))
                            {
                                collect_expr_view_origins(hir, &arg.value, inner_ty, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                            }
                        }
                        return;
                    }
                    Resolution::Def(did) => {
                        if let Some(sig) = fn_sigs.get(did) {
                            for (arg_index, param_index) in
                                call_arg_param_indices(sig, false, args)
                            {
                                if sig.return_loans.borrows_param(param_index) {
                                    collect_expr_view_origins(hir, &args[arg_index].value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                                }
                            }
                            return;
                        }
                    }
                    _ => {}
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
                    let is_generic_std = sig.return_loans.is_empty()
                        && hir.fns.get(&mid).is_some_and(|f| f.builtin_owner.is_some());
                    if !is_generic_std {
                        if sig.return_loans.borrows_param(0) {
                            collect_expr_view_origins(hir, base, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                        }
                        for (arg_index, param_index) in call_arg_param_indices(sig, true, args) {
                            if sig.return_loans.borrows_param(param_index) {
                                collect_expr_view_origins(hir, &args[arg_index].value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                            }
                        }
                        return;
                    }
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
        HirExprKind::StructLit { fields, rest, .. } => {
            if matches!(expected_ty, Some(Ty::View(_) | Ty::MutView(_))) {
                temps.push(expr.span);
            } else {
                for (_, fexpr, _) in fields {
                    if expr_types.get(&fexpr.id).map_or(true, contains_return_view) {
                        collect_expr_view_origins(hir, fexpr, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                    }
                }
                if let Some(r) = rest {
                    collect_expr_view_origins(hir, r, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
                }
            }
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for arg in args {
                if expr_types.get(&arg.value.id).map_or(true, contains_return_view) {
                    collect_expr_view_origins(hir, &arg.value, None, expr_types, fn_sigs, call_trait_ids, borrowed_views, out, temps);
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
        (Ty::Array(..) | Ty::VecList(_) | Ty::Slice(_), "as_mut_slice")
        | (Ty::VecList(_), "get_mut" | "first_mut" | "last_mut")
        | (Ty::Map(..), "get_mut" | "entry")
        | (Ty::MapEntry(..), "or_insert" | "or_insert_with") => Some(true),
        (Ty::Option(_), "as_view")
        | (Ty::Array(..) | Ty::VecList(_) | Ty::Slice(_), "as_slice")
        | (Ty::String, "as_str")
        | (Ty::Owned(_), "view" | "raw" | "raw_str")
        | (Ty::String | Ty::Str | Ty::VecList(_) | Ty::Slice(_), "slice")
        | (Ty::String | Ty::Str, "trim" | "trim_start" | "trim_end" | "split_once" | "split" | "lines" | "bytes")
        | (Ty::Str | Ty::String, "as_bytes") => Some(false),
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
    if let Some((sym, _)) = crate::ty::builtin_method_owner(base_ty) {
        if let Some(&mid) = hir.builtin_inherent_methods.get(&(sym, method.to_owned())) {
            return Some(mid);
        }
    }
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

/// Each branch can coerce different storage into the same slice type.
/// Inspect the original values before their types and origins are joined.
pub(super) fn for_each_view_result(expr: &HirExpr, visit: &mut impl FnMut(&HirExpr)) {
    match &expr.kind {
        HirExprKind::If { then_branch, else_branch, .. } => {
            if let Some(tail) = &then_branch.tail {
                for_each_view_result(tail, visit);
            }
            if let Some(other) = else_branch {
                for_each_view_result(other, visit);
            }
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                for_each_view_result(&arm.body, visit);
            }
        }
        HirExprKind::Block(block) => {
            if let Some(tail) = &block.tail {
                for_each_view_result(tail, visit);
            }
        }
        _ => visit(expr),
    }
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
    // Zero denotes a whole binding. Named shared fields use their one-based
    // declaration order, which is stable across branches and reassignments.
    slot: u32,
    owner: LocalId,
    fields: Vec<String>,
    mutable: bool,
    origin: Span,
}

fn may_repeat(expr: &HirExpr) -> bool {
    matches!(expr.kind,
        HirExprKind::Loop(_) | HirExprKind::While { .. } | HirExprKind::For { .. }
        | HirExprKind::ComptimeFor { .. } | HirExprKind::Closure { .. }
    )
}

// In these contexts an assignment may not execute, or its effects may
// reach an earlier access on the next iteration. Retain all possible loans.
pub(crate) fn may_skip_or_repeat(expr: &HirExpr) -> bool {
    use slime_syntax::ast::BinaryOp;
    match &expr.kind {
        HirExprKind::Binary { op: BinaryOp::And | BinaryOp::Or, .. }
        | HirExprKind::Assert { .. } => true,
        HirExprKind::Match { arms, .. } => arms.iter().any(|a| a.guard.is_some()),
        _ => may_repeat(expr),
    }
}

/// Retain just the view transfers in a repeated region. An early copy may
/// observe a later assignment on the next iteration, including across nested
/// loops. Both passes add sources monotonically until no slot gains a loan.
#[derive(Default)]
pub(super) struct LoopBindings {
    pub(super) active: bool,
    writes: Vec<(LocalId, Vec<PlaceProj>, HirExpr)>,
    dependents: HashMap<Option<LocalId>, Vec<usize>>,
}

impl LoopBindings {
    pub(super) fn begin(&mut self, expr: &HirExpr) -> bool {
        if self.active || !may_repeat(expr) {
            return false;
        }
        self.active = true;
        true
    }

    pub(super) fn record(
        &mut self,
        local: LocalId,
        path: &[PlaceProj],
        value: &HirExpr,
        types: &HashMap<LocalId, Ty>,
    ) {
        if !self.active {
            return;
        }
        // A direct reborrow depends on one binding. Multi-input expressions
        // conservatively depend on every changed binding (the None bucket).
        let mut input = value;
        let source = loop {
            match &input.kind {
                HirExprKind::Field { base, .. } => input = base,
                HirExprKind::MethodCall { base, args, .. } if args.is_empty() => input = base,
                HirExprKind::Path { res: Resolution::Local(id), .. } => {
                    // A string owns its storage. Its identity cannot gain loans.
                    if matches!(types.get(id), Some(Ty::String)) {
                        return;
                    }
                    break Some(*id);
                }
                HirExprKind::Literal(_) => return,
                _ => break None,
            }
        };
        self.dependents.entry(source).or_default().push(self.writes.len());
        self.writes.push((local, path.to_vec(), value.clone()));
    }

    pub(super) fn finish(&mut self) -> Option<Self> {
        self.active = false;
        (!self.writes.is_empty()).then(|| std::mem::take(self))
    }

    pub(super) fn solve(self, mut propagate: impl FnMut(LocalId, &[PlaceProj], &HirExpr) -> bool) {
        let mut pending: Vec<_> = (0..self.writes.len()).collect();
        let mut queued = vec![true; pending.len()];
        while let Some(index) = pending.pop() {
            queued[index] = false;
            let (local, path, value) = &self.writes[index];
            if !propagate(*local, path, value) {
                continue;
            }
            for source in [Some(*local), None] {
                if let Some(readers) = self.dependents.get(&source) {
                    for &reader in readers {
                        if !queued[reader] {
                            queued[reader] = true;
                            pending.push(reader);
                        }
                    }
                }
            }
        }
    }
}

impl loan_flow::Join for Vec<Loan> {
    fn join(&mut self, other: &Self) {
        for loan in other {
            LoanAnalyzer::push_loan(self, loan.clone());
        }
    }
}

type Live = HashSet<(LocalId, u32)>;
type LoanSnapshot = loan_flow::Changes<Vec<Loan>>;

/// Runs NLL caller-side loan checking across `body` so calling any view-returning function or
/// method holds shared/exclusive loans on its `from` source arguments until the returned view's
/// last read or write.
#[allow(clippy::too_many_arguments)]
pub(super) fn check_caller_loans(
    hir: &slime_hir::HirModule,
    params: &[HirParam],
    local_types: &HashMap<LocalId, Ty>,
    expr_types: &crate::checker::HirIdMap<Ty>,
    fn_sigs: &HashMap<DefId, FnSigInfo>,
    call_trait_ids: &crate::checker::HirIdMap<DefId>,
    mut_access_exprs: &HashSet<slime_hir::HirId>,
    move_access_exprs: &HashSet<slime_hir::HirId>,
    views: &HashMap<LocalId, BorrowedViewInfo>,
    closure_captures: &HashMap<LocalId, ClosureCaptures>,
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
                        slot: 0,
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
        move_access_exprs,
        views,
        closure_captures,
        name_to_local,
        from_constraints,
        loans_by_local,
        loan_owners: HashSet::new(),
        tuple_loans_by_local: HashMap::new(),
        conditional_writes: false,
        branch_depth: 0,
        closure_depth: 0,
        loops: LoopBindings::default(),
        branches: loan_flow::Branches::new(),
        joins: HashMap::new(),
        rewind: HashMap::new(),
        emitted: HashSet::new(),
        diags,
    };
    analyzer.collect_block(body);
    if analyzer.loans_by_local.is_empty() {
        return;
    }
    // Include states restored during the backward walk. A retired owner may
    // still need protection at a point before its slot was overwritten.
    let saved = analyzer.rewind.values().chain(analyzer.joins.values())
        .flatten().map(|(_, loans)| loans);
    for loans in analyzer.loans_by_local.values().chain(saved) {
        analyzer.loan_owners.extend(loans.iter().map(|loan| loan.owner));
    }
    let mut live = HashSet::new();
    analyzer.walk_block(body, &mut live, true);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Mutate,
    Move,
}

struct LoanAnalyzer<'a> {
    hir: &'a slime_hir::HirModule,
    local_types: &'a HashMap<LocalId, Ty>,
    expr_types: &'a crate::checker::HirIdMap<Ty>,
    fn_sigs: &'a HashMap<DefId, FnSigInfo>,
    call_trait_ids: &'a crate::checker::HirIdMap<DefId>,
    mut_access_exprs: &'a HashSet<slime_hir::HirId>,
    move_access_exprs: &'a HashSet<slime_hir::HirId>,
    views: &'a HashMap<LocalId, BorrowedViewInfo>,
    closure_captures: &'a HashMap<LocalId, ClosureCaptures>,
    name_to_local: HashMap<String, LocalId>,
    from_constraints: HashMap<LocalId, Vec<LocalId>>,
    loans_by_local: HashMap<LocalId, Vec<Loan>>,
    loan_owners: HashSet<LocalId>,
    tuple_loans_by_local: HashMap<LocalId, Vec<Vec<Loan>>>,
    conditional_writes: bool,
    branch_depth: usize,
    closure_depth: usize,
    loops: LoopBindings,
    branches: loan_flow::Branches<Vec<Loan>>,
    joins: HashMap<slime_hir::HirId, LoanSnapshot>,
    rewind: HashMap<slime_hir::HirId, LoanSnapshot>,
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
            .find(|l| l.slot == loan.slot && l.owner == loan.owner && l.fields == loan.fields)
        {
            existing.mutable |= loan.mutable;
            return;
        }
        out.push(loan);
    }

    fn add_place_loan(&self, expr: &HirExpr, mutable: bool, origin: Span, out: &mut Vec<Loan>) {
        // Reborrowing a shared header keeps its backing owner alive. The
        // containing record and its siblings can still be updated.
        if !mutable && matches!(self.expr_types.get(&expr.id), Some(Ty::Str | Ty::Slice(_)))
            && self.projected_loans(expr, &[], out)
        {
            return;
        }
        if let Some((root, fields)) = extract_place_path(expr) {
            // Record the direct parent local loan as well as all transitive ancestor loans
            // so mutating/reading an intermediate view (`v`) while a sub-view (`c`) is live is caught.
            Self::push_loan(
                out,
                Loan {
                    slot: 0,
                    owner: root,
                    fields,
                    mutable,
                    origin,
                },
            );
            if let Some(existing) = self.loans_by_local.get(&root) {
                for l in existing {
                    let mut merged = l.clone();
                    merged.slot = 0;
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

    fn view_projection(&self, expr: &HirExpr, rest: &[PlaceProj]) -> Option<(LocalId, Vec<PlaceProj>)> {
        let (local, mut path) = view_fields::field_path(expr)?;
        let view = self.views.get(&local)?;
        path.extend_from_slice(rest);
        view.fields.iter().any(|field| view_fields::overlaps(&field.path, &path)).then_some((local, path))
    }

    fn projected_loans(&self, expr: &HirExpr, rest: &[PlaceProj], out: &mut Vec<Loan>) -> bool {
        let Some((local, path)) = self.view_projection(expr, rest) else { return false };
        let view = &self.views[&local];
        if let Some(existing) = self.loans_by_local.get(&local) {
            for loan in existing {
                if loan.slot == 0 || view_fields::overlaps(&view.fields[loan.slot as usize - 1].path, &path) {
                    let mut source = loan.clone();
                    source.slot = 0;
                    Self::push_loan(out, source);
                }
            }
        }
        true
    }

    fn add_alias_place_loan(
        &self,
        place: &PlacePath,
        mutable: bool,
        origin: Span,
        out: &mut Vec<Loan>,
    ) {
        Self::push_loan(
            out,
            Loan {
                slot: 0,
                owner: place.root,
                // Keep the collection's field path. A borrow of an element
                // covers its storage, including operations that can move it,
                // but does not borrow sibling collections of the same owner.
                fields: place.projs.iter().map_while(|proj| match proj {
                    PlaceProj::Field(name) => Some(name.clone()),
                    PlaceProj::Index(_) | PlaceProj::Range { .. } => None,
                }).collect(),
                mutable,
                origin,
            },
        );
        if let Some(existing) = self.loans_by_local.get(&place.root) {
            for loan in existing {
                let mut merged = loan.clone();
                merged.slot = 0;
                merged.mutable |= mutable;
                merged.origin = origin;
                Self::push_loan(out, merged);
            }
        }
    }

    fn collect_expr_loans(&self, expr: &HirExpr, out: &mut Vec<Loan>, include_self_view: bool) {
        if self.projected_loans(expr, &[], out) {
            return;
        }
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
                            slot: 0,
                            owner: *lid,
                            fields: Vec::new(),
                            mutable: false,
                            origin: expr.span,
                        },
                    );
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, fexpr, _) in fields {
                    self.collect_expr_loans(fexpr, out, include_self_view);
                }
                if let Some(rest) = rest {
                    self.collect_expr_loans(rest, out, include_self_view);
                }
            }
            HirExprKind::Loop(body) => {
                let mut values = Vec::new();
                for_each_loop_break_block(body, &mut |value| values.push(value));
                for value in values {
                    self.collect_expr_loans(value, out, include_self_view);
                }
            }
            HirExprKind::Break(Some(value)) => {
                self.collect_expr_loans(value, out, include_self_view);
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
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                for e in elems {
                    self.collect_expr_loans(e, out, include_self_view);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => {
                self.collect_expr_loans(value, out, include_self_view);
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_expr_loans(k, out, include_self_view);
                    self.collect_expr_loans(v, out, include_self_view);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for arg in args {
                    self.collect_expr_loans(&arg.value, out, include_self_view);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                match callee_resolution(callee) {
                    Some(Resolution::Builtin(
                        BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                    )) => {
                        if let Some(arg) = args.first() {
                            self.collect_expr_loans(&arg.value, out, include_self_view);
                        }
                    }
                    Some(Resolution::Builtin(BuiltinSym::FnFmtInto)) => {
                        if let Some(arg) = args.first() {
                            self.add_place_loan(&arg.value, false, expr.span, out);
                        }
                    }
                    Some(Resolution::Def(did)) => {
                        if let Some(sig) = self.fn_sigs.get(did) {
                            if !sig.return_loans.is_empty() {
                                for (arg_index, param_index) in
                                    call_arg_param_indices(sig, false, args)
                                {
                                    if sig.return_loans.borrows_param(param_index) {
                                        self.add_place_loan(
                                            &args[arg_index].value,
                                            sig.return_loans.borrows_mut(param_index),
                                            expr.span,
                                            out,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Some(Resolution::Variant(..)) => {
                        for arg in args {
                            self.collect_expr_loans(&arg.value, out, include_self_view);
                        }
                    }
                    _ => {}
                }
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                if method == "iter" && args.is_empty() {
                    self.collect_expr_loans(base, out, false);
                    return;
                }
                if method == "clone"
                    && args.is_empty()
                    && self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(|t| contains_return_view_in(self.hir, t))
                {
                    self.collect_expr_loans(base, out, false);
                    return;
                }
                let mut loans_from_sig = false;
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
                            loans_from_sig = true;
                            if sig.return_loans.borrows_param(0) {
                                self.add_place_loan(
                                    base,
                                    sig.return_loans.borrows_mut(0),
                                    expr.span,
                                    out,
                                );
                            }
                            for (arg_index, param_index) in call_arg_param_indices(sig, true, args) {
                                if sig.return_loans.borrows_param(param_index) {
                                    self.add_place_loan(
                                        &args[arg_index].value,
                                        sig.return_loans.borrows_mut(param_index),
                                        expr.span,
                                        out,
                                    );
                                }
                            }
                        }
                    }
                }
                if !loans_from_sig {
                    if matches!(method.as_str(), "pop" | "next" | "remove" | "swap_remove")
                        && self.expr_types.get(&base.id).is_some_and(|base_ty| {
                            let base_ty = match base_ty {
                                Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                                other => other,
                            };
                            match base_ty {
                                Ty::VecList(elem) | Ty::Table(elem) => {
                                    contains_return_view_in(self.hir, elem)
                                }
                                Ty::Map(_, elem) => contains_return_view_in(self.hir, elem),
                                _ => false,
                            }
                        })
                    {
                        // The element has left the collection. Keep its backing
                        // loans, without borrowing the vacated slot.
                        self.collect_expr_loans(base, out, false);
                    } else if self
                        .expr_types
                        .get(&expr.id)
                        .is_some_and(type_is_view_alias)
                    {
                        let places = storage_place_paths(
                            self.hir,
                            expr,
                            self.expr_types,
                            self.fn_sigs,
                            self.call_trait_ids,
                            self.views,
                        );
                        if !places.is_empty() {
                            let mutable = self
                                .expr_types
                                .get(&expr.id)
                                .is_some_and(contains_mut_view)
                                || matches!(
                                    method.as_str(),
                                    "as_mut_slice"
                                        | "get_mut"
                                        | "first_mut"
                                        | "last_mut"
                                        | "entry"
                                        | "or_insert"
                                        | "or_insert_with"
                                );
                            for place in places {
                                self.add_alias_place_loan(
                                    &place,
                                    mutable,
                                    expr.span,
                                    out,
                                );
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

    fn binding_value_loans(&self, local: LocalId, loans: &[Loan]) -> Vec<Loan> {
        if self.views.get(&local).is_some_and(|v| !v.fields.is_empty()) {
            loans.to_vec()
        } else {
            loans.iter().cloned().map(|mut loan| {
                loan.slot = 0;
                loan
            }).collect()
        }
    }

    fn bind_pat_loans(&mut self, pat: &HirPattern, loans: Vec<Loan>) {
        match &pat.kind {
            HirPatternKind::Binding { local, subpattern, .. } => {
                let ty_holds_view = self
                    .local_types
                    .get(local)
                    .is_some_and(|t| contains_return_view_in(self.hir, t));
                if ty_holds_view {
                    let normalized = self.binding_value_loans(*local, &loans);
                    self.loans_by_local.insert(*local, normalized);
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
                                let normalized = self.binding_value_loans(lid, &loans);
                                self.loans_by_local.insert(lid, normalized);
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
                            let normalized = self.binding_value_loans(lid, &loans);
                            self.loans_by_local.insert(lid, normalized);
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

    fn field_loans(&self, view: &BorrowedViewInfo, path: &[PlaceProj], value: &HirExpr) -> Vec<Loan> {
        let mut out = Vec::new();
        for (idx, field) in view.fields.iter().enumerate() {
            let Some(rest) = field.suffix(path) else { continue };
            view_fields::field_values(value, rest, &mut |expr, suffix| {
                let mut sources = Vec::new();
                if !self.projected_loans(expr, suffix, &mut sources) {
                    if matches!(self.expr_types.get(&expr.id), Some(Ty::String | Ty::Array(..) | Ty::VecList(_))) {
                        self.add_place_loan(expr, false, expr.span, &mut sources);
                    } else {
                        sources = self.loans_for_init(expr);
                    }
                }
                for mut source in sources {
                    source.slot = idx as u32 + 1;
                    Self::push_loan(&mut out, source);
                }
            });
        }
        out
    }

    fn collect_let_loans(&mut self, pattern: &HirPattern, init: &HirExpr) {
        if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
            if let Some(view) = self.views.get(local).filter(|v| !v.fields.is_empty()) {
                let loans = self.field_loans(view, &[], init);
                self.loans_by_local.insert(*local, loans);
                return;
            }
        }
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
        let loans = match &pattern.kind {
            HirPatternKind::Binding { local, .. } => self.binding_loans(*local, init),
            _ => self.loans_for_init(init),
        };
        self.bind_pat_loans(pattern, loans);
    }

    fn binding_loans(&self, local: LocalId, init: &HirExpr) -> Vec<Loan> {
        if !matches!(self.local_types.get(&local), Some(Ty::Slice(_))) {
            return self.loans_for_init(init);
        }
        let mut loans = Vec::new();
        for_each_view_result(init, &mut |expr| {
            if matches!(self.expr_types.get(&expr.id), Some(Ty::Array(..) | Ty::VecList(_)))
                && extract_place_path(expr).is_some()
            {
                self.add_place_loan(expr, false, expr.span, &mut loans);
            } else {
                for loan in self.loans_for_init(expr) {
                    Self::push_loan(&mut loans, loan);
                }
            }
        });
        loans
    }

    fn loans_for_init(&self, init: &HirExpr) -> Vec<Loan> {
        let mut loans = self.expr_loans(init);
        let tracked_static_place = place_path_from_expr(init)
            .and_then(|place| self.views.get(&place.root))
            .is_some_and(|view| view.sources.is_empty());
        if loans.is_empty()
            && !tracked_static_place
            && self.view_projection(init, &[]).is_none()
        {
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

    fn reaches_join(&self, expr: &HirExpr) -> bool {
        // A break/continue edge must retain loop-carried uses. Only prune
        // diverging arms where no enclosing loop or closure can resume them.
        self.conditional_writes || self.expr_types.get(&expr.id) != Some(&Ty::Never)
    }

    fn block_reaches_join(&self, block: &HirBlock) -> bool {
        let last = block.tail.as_deref().or_else(|| match &block.stmts.last()?.kind {
            HirStmtKind::Expr { expr, .. } => Some(expr),
            _ => None,
        });
        last.map_or(true, |expr| self.reaches_join(expr))
    }

    fn finish_arm(&mut self, id: slime_hir::HirId, reaches_join: bool) {
        let outgoing = self.branches.finish_arm(&mut self.loans_by_local, reaches_join);
        if !self.loops.active && !outgoing.is_empty() {
            self.rewind.insert(id, outgoing);
        }
    }

    fn finish_branch(&mut self, id: slime_hir::HirId) {
        let previous = self.branches.end(&mut self.loans_by_local);
        if !self.loops.active && !previous.is_empty() {
            self.joins.insert(id, previous);
        }
    }

    fn rewind_loans(&mut self, id: slime_hir::HirId) {
        if let Some(snapshot) = self.rewind.remove(&id) {
            self.loans_by_local.extend(snapshot);
        }
    }

    fn record_stored_loans(&mut self, dest: &HirExpr, value: &HirExpr, span: Span) {
        let places = storage_place_paths(
            self.hir,
            dest,
            self.expr_types,
            self.fn_sigs,
            self.call_trait_ids,
            self.views,
        );
        for place in places {
            self.record_stored_loans_place(place, value, span);
        }
    }

    fn record_stored_loans_place(&mut self, place: PlacePath, value: &HirExpr, span: Span) {
        let root = place.root;
        let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
        if !type_stores_view_loans(self.hir, &root_ty) {
            return;
        }
        let value_ty = self.expr_types.get(&value.id).cloned().unwrap_or(Ty::Error);
        let value_has_view = contains_return_view_in(self.hir, &value_ty);
        if !value_has_view && (value_ty.is_copy(self.hir) || matches!(value_ty, Ty::Error | Ty::Never)) {
            return;
        }
        let mut item_loans = self.expr_loans(value);
        if item_loans.is_empty() && !value_has_view {
            if let Some((root, fields)) = extract_place_path(value) {
                item_loans.push(Loan {
                    slot: 0,
                    owner: root,
                    fields,
                    mutable: false,
                    origin: value.span,
                });
            }
        }
        if let Some(allowed) = self.from_constraints.get(&root).cloned() {
            for loan in &item_loans {
                if !allowed.contains(&loan.owner) {
                    let src_name = self.hir.local(loan.owner).map_or("?", |l| l.name.as_str());
                    let out_name = self.hir.local(root).map_or("?", |l| l.name.as_str());
                    self.diags.push(
                        Diagnostic::error(format!(
                            "value stored into `{out_name}` borrows from `{src_name}`, which is not listed in its `from` clause"
                        ))
                        .with_code("E0409")
                        .with_primary(span, "loan source not permitted by `from`"),
                    );
                }
            }
        }
        let slots: Vec<u32> = match self
            .views
            .get(&root)
            .filter(|view| !view.fields.is_empty())
        {
            Some(view) => {
                let mut slots = Vec::new();
                for (idx, field) in view.fields.iter().enumerate() {
                    if view_fields::overlaps(&field.path, &place.projs) {
                        slots.push(idx as u32 + 1);
                    }
                }
                if slots.is_empty() {
                    slots.push(0);
                }
                slots
            }
            None => vec![0],
        };
        let entry = self.loans_by_local.entry(root).or_default();
        for loan in item_loans {
            for &slot in &slots {
                let mut stored = loan.clone();
                stored.slot = slot;
                Self::push_loan(entry, stored);
            }
        }
        self.loops
            .record(root, &place.projs, value, self.local_types);
    }

    fn record_clear_loans(&mut self, base: &HirExpr, expr_id: slime_hir::HirId) {
        if self.conditional_writes
            || self.loops.active
            || self.branch_depth > 0
            || self.closure_depth > 0
        {
            return;
        }
        let places = storage_place_paths(
            self.hir,
            base,
            self.expr_types,
            self.fn_sigs,
            self.call_trait_ids,
            self.views,
        );
        let mut previous = Vec::new();
        for place in places {
            let root = place.root;
            let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
            if !type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            let slots: Option<Vec<u32>> = self
                .views
                .get(&root)
                .filter(|view| !view.fields.is_empty())
                .map(|view| {
                    view.fields
                        .iter()
                        .enumerate()
                        .filter(|(_, field)| view_fields::overlaps(&field.path, &place.projs))
                        .map(|(idx, _)| idx as u32 + 1)
                        .collect()
                });
            let old = self.loans_by_local.get(&root).cloned().unwrap_or_default();
            if old.is_empty() {
                continue;
            }
            let entry = self.loans_by_local.get_mut(&root).expect("existing loans");
            self.branches.changing(root, entry);
            match &slots {
                Some(slots) => entry.retain(|loan| !slots.contains(&loan.slot)),
                None => entry.clear(),
            }
            previous.push((root, old));
        }
        if !previous.is_empty() {
            self.rewind.insert(expr_id, previous);
        }
    }

    fn apply_signature_storage(
        &mut self,
        sig: &FnSigInfo,
        skip_self: bool,
        receiver: Option<&HirExpr>,
        args: &[HirCallArg],
        span: Span,
    ) {
        let effects = signature_storage_effects(
            self.hir,
            sig,
            skip_self,
            receiver,
            args,
            self.expr_types,
        );
        for effect in effects {
            let dest = match effect.target {
                StorageValueRef::Receiver => receiver,
                StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
            };
            let Some(dest) = dest else { continue };
            for source in effect.sources {
                let src = match source {
                    StorageValueRef::Receiver => receiver,
                    StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
                };
                if let Some(src) = src {
                    self.record_stored_loans(dest, src, span);
                }
            }
        }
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
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        if self.loops.active && self.views.contains_key(local) {
                            self.loops.record(*local, &[], init, self.local_types);
                        }
                    }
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
                                        slot: 0,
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
                        let outer = std::mem::replace(&mut self.conditional_writes, true);
                        self.collect_block(eb);
                        self.conditional_writes = outer;
                    }
                }
                HirStmtKind::Assign { target, op, value } => {
                    self.collect_expr(target);
                    self.collect_expr(value);
                    if let Some((id, path)) = view_fields::field_path(target) {
                        if let Some(view) = self.views.get(&id).filter(|v| v.fields.iter().any(|f| f.suffix(&path).is_some())) {
                            self.loops.record(id, &path, value, self.local_types);
                            let updates = self.field_loans(view, &path, value);
                            let entry = self.loans_by_local.entry(id).or_default();
                            self.branches.changing(id, entry);
                            // Rewind even a possible store. Its new owner was not
                            // borrowed yet before the RHS was evaluated.
                            if !self.conditional_writes {
                                self.rewind.insert(stmt.id, vec![(id, entry.clone())]);
                                entry.retain(|loan| loan.slot == 0 ||
                                    !view.fields[loan.slot as usize - 1].replaced_by(&path));
                            }
                            for loan in updates {
                                Self::push_loan(entry, loan);
                            }
                            continue;
                        }
                    }
                    if let HirExprKind::Path {
                        segments,
                        res: Resolution::Local(lid),
                    } = &target.kind
                    {
                        if segments.len() == 1
                            && self.local_types.get(lid).is_some_and(contains_return_view)
                        {
                            self.loops.record(*lid, &[], value, self.local_types);
                            let view_fields = self
                                .views
                                .get(lid)
                                .filter(|view| !view.fields.is_empty());
                            let new_loans = if let Some(view) = view_fields {
                                self.field_loans(view, &[], value)
                            } else {
                                self.binding_loans(*lid, value)
                            };
                            let tracked_local = self.views.contains_key(lid);
                            if !self.conditional_writes
                                && !self.from_constraints.contains_key(lid)
                                // A tracked slot with no loan holds a static value.
                                && (!new_loans.is_empty()
                                    || matches!(value.kind, HirExprKind::Literal(_))
                                    || self.view_projection(value, &[]).is_some()
                                    || tracked_local)
                            {
                                let entry = self.loans_by_local.entry(*lid).or_default();
                                self.branches.changing(*lid, entry);
                                let old = std::mem::replace(entry, new_loans);
                                self.rewind.insert(stmt.id, vec![(*lid, old)]);
                            } else if !new_loans.is_empty() {
                                let entry = self.loans_by_local.entry(*lid).or_default();
                                self.branches.changing(*lid, entry);
                                for l in new_loans {
                                    Self::push_loan(entry, l);
                                }
                            }
                            continue;
                        }
                    }
                    if *op == AssignOp::Assign
                        && !matches!(&target.kind, HirExprKind::Path { .. })
                    {
                        self.record_stored_loans(target, value, stmt.span);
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
        let outer = self.conditional_writes;
        self.conditional_writes |= may_skip_or_repeat(expr);
        let outer_loop = self.loops.begin(expr);
        if outer_loop {
            // Snapshot the entry once. Iterations share a fixed point, but
            // statements before the loop still see the original bindings.
            self.branches.begin();
        }
        self.collect_inner(expr);
        if outer_loop {
            if let Some(bindings) = self.loops.finish() {
                bindings.solve(|id, path, value| {
                    let updates = match self.views.get(&id) {
                        Some(view) if !view.fields.is_empty() => self.field_loans(view, path, value),
                        _ => self.binding_loans(id, value),
                    };
                    let entry = self.loans_by_local.entry(id).or_default();
                    let old_len = entry.len();
                    loan_flow::Join::join(entry, &updates);
                    old_len != entry.len()
                });
            }
            self.branches.finish_arm(&mut self.loans_by_local, true);
            self.finish_branch(expr.id);
        }
        self.conditional_writes = outer;
    }

    fn collect_inner(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::Block(b)
            | HirExprKind::Loop(b)
            | HirExprKind::ComptimeFor { body: b, .. } => {
                self.collect_block(b);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.collect_expr(cond);
                self.branches.begin();
                self.branch_depth += 1;
                self.collect_block(then_branch);
                self.finish_arm(then_branch.id, self.block_reaches_join(then_branch));
                if let Some(e) = else_branch {
                    self.collect_expr(e);
                    self.finish_arm(e.id, self.reaches_join(e));
                } else {
                    self.branches.finish_arm(&mut self.loans_by_local, true);
                }
                self.branch_depth -= 1;
                self.finish_branch(expr.id);
            }
            HirExprKind::While { cond, body } => {
                self.collect_expr(cond);
                self.collect_block(body);
            }
            HirExprKind::For { binders, iter, body, .. } => {
                self.collect_expr(iter);
                let iter_loans = self.expr_loans(iter);
                let saved = self.name_to_local.clone();
                for (_, pat) in binders {
                    self.register_pat_names(pat);
                    self.bind_pat_loans(pat, iter_loans.clone());
                }
                self.collect_block(body);
                self.name_to_local = saved;
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.collect_expr(scrutinee);
                let sc_loans = self.expr_loans(scrutinee);
                self.branches.begin();
                self.branch_depth += 1;
                for arm in arms {
                    let saved = self.name_to_local.clone();
                    self.register_pat_names(&arm.pattern);
                    self.bind_pat_loans(&arm.pattern, sc_loans.clone());
                    if matches!(scrutinee.kind, HirExprKind::Index { .. }) {
                        let mut loans = Vec::new();
                        self.add_place_loan(scrutinee, false, scrutinee.span, &mut loans);
                        let mut bound = HashSet::new();
                        collect_pat_locals(&arm.pattern, &mut bound);
                        for id in bound {
                            if self.views.contains_key(&id) && self.local_types.get(&id).is_some_and(|t| !t.is_copy(self.hir)) {
                                let entry = self.loans_by_local.entry(id).or_default();
                                for loan in &loans {
                                    Self::push_loan(entry, loan.clone());
                                }
                            }
                        }
                    }
                    if let Some(g) = &arm.guard {
                        self.collect_expr(g);
                    }
                    self.collect_expr(&arm.body);
                    self.finish_arm(arm.body.id, self.reaches_join(&arm.body));
                    self.name_to_local = saved;
                }
                self.branch_depth -= 1;
                self.finish_branch(expr.id);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.collect_expr(callee);
                for a in args {
                    self.collect_expr(&a.value);
                }
                self.check_call_participants_conflicts(None, args, expr.span);
                if let Some(Resolution::Def(did)) = callee_resolution(callee) {
                    if let Some(sig) = self.fn_sigs.get(did).cloned() {
                        self.apply_signature_storage(&sig, false, None, args, expr.span);
                    }
                } else {
                    let mut caps: Vec<LocalId> = Vec::new();
                    if let HirExprKind::Path {
                        res: Resolution::Local(clid),
                        ..
                    } = &callee.kind
                    {
                        if let Some((_, mut_caps)) = self.closure_captures.get(clid) {
                            for (cap, _) in mut_caps {
                                caps.push(*cap);
                            }
                        }
                    } else if let HirExprKind::Closure {
                        params,
                        body: callee_body,
                        ..
                    } = &callee.kind
                    {
                        let mut bound = HashSet::new();
                        for (_, pat, _) in params {
                            collect_pat_locals(pat, &mut bound);
                        }
                        let mut free = Vec::new();
                        super::collect_expr_mut_free_locals(
                            callee_body,
                            &bound,
                            &mut free,
                        );
                        for (cap, _) in free {
                            caps.push(cap);
                        }
                    }
                    for cap in caps {
                        let root_ty =
                            self.local_types.get(&cap).cloned().unwrap_or(Ty::Error);
                        if !type_stores_view_loans(self.hir, &root_ty) {
                            continue;
                        }
                        for arg in args {
                            let ty =
                                self.expr_types.get(&arg.value.id).cloned().unwrap_or(Ty::Error);
                            if !contains_return_view_in(self.hir, &ty)
                                && (ty.is_copy(self.hir)
                                    || matches!(ty, Ty::Error | Ty::Never))
                            {
                                continue;
                            }
                            self.record_stored_loans_place(
                                PlacePath::local(cap),
                                &arg.value,
                                expr.span,
                            );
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
                if let Some(mid) = resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    self.expr_types,
                    self.call_trait_ids,
                ) {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        self.apply_signature_storage(&sig, true, Some(base), args, expr.span);
                    }
                } else {
                    let recv_ty = self.expr_types.get(&base.id).cloned().unwrap_or(Ty::Error);
                    for idx in builtin_stored_args(&recv_ty, method, args.len()) {
                        self.record_stored_loans(base, &args[idx].value, expr.span);
                    }
                    if method == "or_insert_with" {
                        let inner = match &recv_ty {
                            Ty::View(inner) | Ty::MutView(inner) => inner.as_ref(),
                            other => other,
                        };
                        if matches!(inner, Ty::MapEntry(..)) {
                            if let Some(arg) = args.first() {
                                if let HirExprKind::Closure { body, .. } = &arg.value.kind {
                                    self.record_stored_loans(base, body, expr.span);
                                }
                            }
                        }
                    }
                    if method == "clear" {
                        self.record_clear_loans(base, expr.id);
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
                self.closure_depth += 1;
                self.collect_expr(e);
                self.closure_depth -= 1;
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
            HirExprKind::Provide { providers, body } => {
                for provider in providers {
                    self.collect_expr(provider);
                }
                self.collect_block(body);
            }
            HirExprKind::Assert { cond, message } => {
                self.collect_expr(cond);
                if let Some(msg) = message {
                    self.collect_expr(msg);
                }
            }
            HirExprKind::FormatString { parts } => {
                for part in parts {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        self.collect_expr(expr);
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end) {
                    self.collect_expr(bound);
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                for arg in args.iter().flatten() {
                    self.collect_expr(&arg.value);
                }
            }
            HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Return(None)
            | HirExprKind::Break(None) | HirExprKind::Continue | HirExprKind::Error => {}
        }
    }

    fn check_call_participants_conflicts(
        &mut self,
        receiver: Option<(&HirExpr, bool)>,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let mut participants: Vec<(&HirExpr, bool, Span, Vec<Loan>)> = Vec::new();
        let outgoing_loans = |expr: &HirExpr, is_mut: bool| {
            // A temporary view used to compute a Copy scalar ends before the
            // next argument. A mutable place remains borrowed for the call
            // even when its value has a Copy type.
            if is_mut || self.expr_types.get(&expr.id).is_some_and(|ty| {
                contains_return_view_in(self.hir, ty)
                    || (!ty.is_copy(self.hir) && !matches!(ty, Ty::Error | Ty::Never))
            }) {
                self.expr_loans(expr)
            } else {
                Vec::new()
            }
        };
        if let Some((base, is_mut)) = receiver {
            participants.push((base, is_mut, base.span, outgoing_loans(base, is_mut)));
        }
        for a in args {
            let is_mut = matches!(a.mode, ArgMode::Mut | ArgMode::Take)
                || self.move_access_exprs.contains(&a.value.id);
            participants.push((&a.value, is_mut, a.span, outgoing_loans(&a.value, is_mut)));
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
        access: Access,
        live: &Live,
    ) {
        if live.is_empty() || !self.loan_owners.contains(&owner) {
            return;
        }
        // Keep the same deterministic diagnostic order without allocating
        // and sorting every live slot on every access.
        let conflict = live.iter().filter_map(|&(holder, slot)| {
            if holder == owner {
                return None;
            }
            let loan = self.loans_by_local.get(&holder)?.iter().find(|loan| {
                (loan.slot == 0 || loan.slot == slot) && loan.owner == owner
                    && (access != Access::Read || loan.mutable) && paths_overlap(&loan.fields, fields)
            })?;
            Some((holder, slot, loan))
        }).min_by_key(|(holder, slot, _)| (holder.0, *slot));
        let Some((holder, _, loan)) = conflict else { return };
        if !self.emitted.insert((holder.0, span.start, span.end)) {
            return;
        }
        let holder_name = self.hir.local(holder).map_or("view", |l| l.name.as_str());
        let owner_name = self.hir.local(owner).map_or("?", |l| l.name.as_str());
        let verb = match access {
            Access::Move => "move",
            Access::Mutate => "mutate",
            Access::Read => "read",
        };
        let kind = if loan.mutable { "mutable view" } else { "borrowed view" };
        self.diags.push(
            Diagnostic::error(format!(
                "cannot {verb} `{owner_name}` while `{holder_name}` holds an active {kind} of `{owner_name}`"
            ))
            .with_code("E0404")
            .with_primary(span, format!("conflicting access to `{owner_name}` while `{holder_name}` is still live"))
            .with_secondary(loan.origin, format!("`{owner_name}` borrowed by `{holder_name}` here"))
            .with_help(format!("finish using `{holder_name}` before you {verb} `{owner_name}`")),
        );
    }

    fn mark_live(&self, live: &mut Live, id: LocalId, path: &[PlaceProj]) {
        if !self.loans_by_local.contains_key(&id) {
            return;
        }
        if let Some(view) = self.views.get(&id).filter(|v| !v.fields.is_empty()) {
            for (idx, field) in view.fields.iter().enumerate() {
                if view_fields::overlaps(&field.path, path) {
                    live.insert((id, idx as u32 + 1));
                }
            }
        } else {
            live.insert((id, 0));
        }
    }

    fn kill_live(&self, live: &mut Live, id: LocalId, path: &[PlaceProj]) {
        if let Some(view) = self.views.get(&id).filter(|v| !v.fields.is_empty()) {
            for (idx, field) in view.fields.iter().enumerate() {
                if field.replaced_by(path) {
                    live.remove(&(id, idx as u32 + 1));
                }
            }
        } else {
            live.remove(&(id, 0));
        }
    }

    fn walk_block(&mut self, block: &HirBlock, live: &mut Live, emit: bool) {
        if let Some(tail) = &block.tail {
            self.walk_expr(tail, live, emit);
        }
        for stmt in block.stmts.iter().rev() {
            self.walk_stmt(stmt, live, emit);
        }
    }

    fn walk_stmt(&mut self, stmt: &HirStmt, live: &mut Live, emit: bool) {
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
                    self.kill_live(live, lid, &[]);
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
                        self.check_access_against_live(root, &fields, target.span, Access::Mutate, live);
                    }
                }
                if !self.rewind.contains_key(&stmt.id) {
                    if let Some((root, path)) = view_fields::field_path(target).filter(|(_, path)| !path.is_empty()) {
                        self.mark_live(live, root, &path);
                    } else if let Some((root, _)) = extract_place_path(target) {
                        if !matches!(target.kind, HirExprKind::Path { .. }) { self.mark_live(live, root, &[]); }
                    }
                }
                if let Some(previous) = self.rewind.remove(&stmt.id) {
                    for (slot, loans) in previous {
                        let path = view_fields::field_path(target).map(|(_, path)| path).unwrap_or_default();
                        self.kill_live(live, slot, &path);
                        self.loans_by_local.insert(slot, loans);
                    }
                }
                self.walk_place_indices(target, live, emit);
                self.walk_expr(value, live, emit);
            }
            HirStmtKind::Expr { expr, .. } => self.walk_expr(expr, live, emit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    fn walk_place_indices(&mut self, target: &HirExpr, live: &mut Live, emit: bool) {
        match &target.kind {
            HirExprKind::Field { base, .. } => self.walk_place_indices(base, live, emit),
            HirExprKind::Index { base, index } => {
                self.walk_expr(index, live, emit);
                self.walk_place_indices(base, live, emit);
            }
            _ => {}
        }
    }

    fn walk_arguments(&mut self, args: &[HirCallArg], live: &mut Live, emit: bool) {
        for arg in args.iter().rev() {
            if emit && matches!(arg.mode, ArgMode::Mut | ArgMode::Take) {
                if let Some((root, fields)) = extract_place_path(&arg.value) {
                    // Use the same place span as the expression walk so an
                    // explicit mut argument reports the conflict only once.
                    self.check_access_against_live(root, &fields, arg.value.span, if arg.mode == ArgMode::Take { Access::Move } else { Access::Mutate }, live);
                }
            }
            self.walk_expr(&arg.value, live, emit);
        }
    }

    fn walk_expr(&mut self, expr: &HirExpr, live: &mut Live, emit: bool) {
        let outer = self.conditional_writes;
        self.conditional_writes |= may_skip_or_repeat(expr);
        self.walk_inner(expr, live, emit);
        if may_repeat(expr) {
            if let Some(entry) = self.joins.remove(&expr.id) {
                self.loans_by_local.extend(entry);
            }
        }
        self.conditional_writes = outer;
    }

    fn access(&self, expr: &HirExpr) -> Access {
        if self.move_access_exprs.contains(&expr.id) {
            Access::Move
        } else if self.mut_access_exprs.contains(&expr.id) {
            Access::Mutate
        } else {
            Access::Read
        }
    }

    fn walk_inner(&mut self, expr: &HirExpr, live: &mut Live, emit: bool) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if emit {
                    let access = self.access(expr);
                    self.check_access_against_live(*lid, &[], expr.span, access, live);
                }
                self.mark_live(live, *lid, &[]);
            }
            HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
                if let Some((root, fields)) = extract_place_path(expr) {
                    if emit {
                        let access = self.access(expr);
                        self.check_access_against_live(root, &fields, expr.span, access, live);
                    }
                    // The path records fields, but each subscript is also
                    // an evaluated expression and may use another live loan.
                    let path = view_fields::field_path(expr).map(|(_, path)| path).unwrap_or_default();
                    self.mark_live(live, root, &path);
                    self.walk_place_indices(expr, live, emit);
                    return;
                }
                if let HirExprKind::Index { index, .. } = &expr.kind {
                    self.walk_expr(index, live, emit);
                }
                self.walk_expr(base, live, emit);
            }
            HirExprKind::Block(b) | HirExprKind::ComptimeFor { body: b, .. } => {
                self.walk_block(b, live, emit);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if let Some(input) = self.joins.remove(&expr.id) {
                    self.loans_by_local.extend(input);
                }
                let mut then_live = if self.block_reaches_join(then_branch) { live.clone() } else { HashSet::new() };
                self.rewind_loans(then_branch.id);
                self.walk_block(then_branch, &mut then_live, emit);
                let mut else_live = live.clone();
                if let Some(e) = else_branch {
                    if !self.reaches_join(e) {
                        else_live.clear();
                    }
                    self.rewind_loans(e.id);
                    self.walk_expr(e, &mut else_live, emit);
                }
                *live = then_live;
                live.extend(else_live);
                self.walk_expr(cond, live, emit);
            }
            HirExprKind::Match { scrutinee, arms } => {
                if let Some(input) = self.joins.remove(&expr.id) {
                    self.loans_by_local.extend(input);
                }
                let mut joined = HashSet::new();
                for arm in arms {
                    let mut arm_live = if self.reaches_join(&arm.body) { live.clone() } else { HashSet::new() };
                    self.rewind_loans(arm.body.id);
                    self.walk_expr(&arm.body, &mut arm_live, emit);
                    if let Some(g) = &arm.guard {
                        self.walk_expr(g, &mut arm_live, emit);
                    }
                    let mut bound = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut bound);
                    for lid in bound {
                        self.kill_live(&mut arm_live, lid, &[]);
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
            HirExprKind::For { binders, iter, body, .. } => {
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
                // The iterable holds its loan throughout the loop. Item bindings
                // come into existence only after the iterable is evaluated.
                let mut bound = HashSet::new();
                for (_, pattern) in binders {
                    collect_pat_locals(pattern, &mut bound);
                }
                for local in bound {
                    self.kill_live(&mut loop_live, local, &[]);
                }
                *live = loop_live;
                self.walk_expr(iter, live, emit);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.walk_arguments(args, live, emit);
                self.walk_expr(callee, live, emit);
            }
            HirExprKind::MethodCall {
                base,
                method,
                args,
                ..
            } => {
                self.walk_arguments(args, live, emit);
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
                        self.check_access_against_live(root, &fields, base.span, Access::Mutate, live);
                    }
                }
                self.walk_expr(base, live, emit);
                if let Some(previous) = self.rewind.remove(&expr.id) {
                    for (slot, loans) in previous {
                        self.loans_by_local.insert(slot, loans);
                    }
                }
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.walk_expr(rhs, live, emit);
                self.walk_expr(lhs, live, emit);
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
            HirExprKind::Provide { providers, body } => {
                self.walk_block(body, live, emit);
                for provider in providers.iter().rev() {
                    self.walk_expr(provider, live, emit);
                }
            }
            HirExprKind::Assert { cond, message } => {
                if let Some(msg) = message {
                    self.walk_expr(msg, live, emit);
                }
                self.walk_expr(cond, live, emit);
            }
            HirExprKind::FormatString { parts } => {
                for part in parts.iter().rev() {
                    if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                        self.walk_expr(expr, live, emit);
                    }
                }
            }
            HirExprKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end).rev() {
                    self.walk_expr(bound, live, emit);
                }
            }
            HirExprKind::EnumShorthand { args, .. } => {
                if let Some(args) = args {
                    self.walk_arguments(args, live, emit);
                }
            }
            HirExprKind::FieldProject { base, .. } => self.walk_expr(base, live, emit),
            HirExprKind::Literal(_) | HirExprKind::Path { .. } | HirExprKind::Return(None)
            | HirExprKind::Break(None) | HirExprKind::Continue | HirExprKind::Error => {}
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
