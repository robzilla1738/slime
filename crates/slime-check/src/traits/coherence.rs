//! Trait coherence (overlap checking), supertrait enforcement, impl completeness,
//! blanket/conditional impl satisfaction, default method lookup, and associated
//! item resolution.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{DefId, HirGenericParam, HirImpl, HirModule, HirTrait, HirType, HirTypeKind, Resolution};

use crate::checker::{resolve_hir_type, t10, t12, Checker};
use crate::ty::{subst_ty, InferKind, Ty, TypeCtx};

pub(crate) type ActiveBounds = HashMap<u32, Vec<(Option<DefId>, String, Span)>>;

/// A fresh impl probe owns a separate inference table. Caller variables,
/// including nested ones, have no meaning in that table even if ids coincide.
pub(super) fn pending_input(ty: &Ty) -> bool {
    use crate::ty::ConstLen;
    match ty {
        Ty::Infer(_) | Ty::Array(_, Some(ConstLen::Infer(_))) => true,
        Ty::TypeRef(t)
        | Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::ColumnsView { elem: t, .. }
        | Ty::Id(t)
        | Ty::Set(t)
        | Ty::Tape(t)
        | Ty::DiffWitness(t)
        | Ty::Owned(t)
        | Ty::Shared(t)
        | Ty::Weak(t)
        | Ty::Box(t)
        | Ty::Ptr(t)
        | Ty::MutPtr(t)
        | Ty::Secret(t)
        | Ty::Wrapping(t)
        | Ty::Saturating(t)
        | Ty::Chan(t)
        | Ty::RecvState(t)
        | Ty::SendOwnedResult(t)
        | Ty::RecvWaitResult(t)
        | Ty::SendWaitResult(t)
        | Ty::WaitEvent(t)
        | Ty::Lock(t)
        | Ty::Iter(t)
        | Ty::Slice(t)
        | Ty::View(t)
        | Ty::MutView(t)
        | Ty::Range(t)
        | Ty::Array(t, _) => pending_input(t),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) | Ty::Run(a, b) => {
            pending_input(a) || pending_input(b)
        }
        Ty::Branch(a, b, c) => pending_input(a) || pending_input(b) || pending_input(c),
        Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter().any(pending_input),
        Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
            params.iter().any(|(_, t)| pending_input(t)) || pending_input(ret)
        }
        _ => false,
    }
}

/// Instantiates an `impl` block's generic params with fresh disjoint inference variables.
fn freshen_impl(
    tctx: &mut TypeCtx,
    generics: &[HirGenericParam],
) -> (Vec<Ty>, ActiveBounds) {
    let mut args = Vec::with_capacity(generics.len());
    let mut bounds = HashMap::new();
    for gp in generics {
        let kind = if gp.is_const { InferKind::Const } else { InferKind::General };
        args.push(tctx.fresh(kind));
        let b: Vec<(Option<DefId>, String, Span)> = gp
            .bounds
            .iter()
            .enumerate()
            .map(|(i, name)| (gp.bound_ids.get(i).copied().flatten(), name.clone(), gp.span))
            .collect();
        bounds.insert(gp.index, b);
    }
    (args, bounds)
}

/// Resolves a `HirTrait`'s supertrait list (both canonical `DefId`s and built-in markers).
pub(crate) fn expand_trait_supertraits(
    hir: &HirModule,
    trait_id: DefId,
) -> (Vec<DefId>, Vec<String>) {
    let mut ids = vec![trait_id];
    let mut builtins = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(trait_id);
    let mut cursor = 0usize;
    while cursor < ids.len() {
        let tid = ids[cursor];
        cursor += 1;
        let Some(tr) = hir.traits.get(&tid) else {
            continue;
        };
        for b in &tr.builtin_supertraits {
            if !builtins.contains(b) {
                builtins.push(b.clone());
            }
        }
        for &sid in &tr.supertrait_ids {
            if seen.insert(sid) {
                ids.push(sid);
            }
        }
        for sname in &tr.supertraits {
            if let Some(&sid) = hir
                .symbols
                .get(sname)
                .filter(|id| hir.traits.contains_key(id))
            {
                if seen.insert(sid) {
                    ids.push(sid);
                }
            }
        }
    }
    (ids, builtins)
}

/// Checks whether `active_bounds[idx]` guarantees `req` directly or via a supertrait bound.
pub(crate) fn active_bounds_satisfy_transfer(
    hir: &HirModule,
    active_bounds: &ActiveBounds,
    idx: u32,
    req: t12::Boundary,
) -> bool {
    let want = if req == t12::Boundary::Transfer { "Send" } else { "Sync" };
    active_bounds.get(&idx).is_some_and(|bs| {
        bs.iter().any(|(id, n, _)| match id {
            None => n == want || (want == "Sync" && n == "Send"),
            Some(tid) => {
                let (_, builtins) = expand_trait_supertraits(hir, *tid);
                builtins
                    .iter()
                    .any(|b| b == want || (want == "Sync" && b == "Send"))
            }
        })
    })
}

/// Returns whether a trait or any of its transitive supertraits carries a `Send`/`Sync` bound.
pub(crate) fn trait_transfer_requirement(
    hir: &HirModule,
    trait_id: DefId,
) -> Option<t12::Boundary> {
    let (_, builtins) = expand_trait_supertraits(hir, trait_id);
    if builtins.iter().any(|b| b == "Send") {
        Some(t12::Boundary::Transfer)
    } else if builtins.iter().any(|b| b == "Sync") {
        Some(t12::Boundary::Scoped)
    } else {
        None
    }
}

/// Resolves whether two `impl` blocks for the same canonical trait have overlapping heads
/// `(trait_args, target)`. Unifies both heads under disjoint fresh inference variables.
fn impl_heads_overlap(hir: &HirModule, a: &HirImpl, b: &HirImpl) -> bool {
    if a.trait_args.len() != b.trait_args.len() {
        return false;
    }
    let mut tctx = TypeCtx::new();
    let (args_a, _) = freshen_impl(&mut tctx, &a.generics);
    let (args_b, _) = freshen_impl(&mut tctx, &b.generics);
    let target_a = subst_ty(&resolve_hir_type(hir, &a.target), &args_a);
    let target_b = subst_ty(&resolve_hir_type(hir, &b.target), &args_b);
    if !tctx.unify(&target_a, &target_b) {
        return false;
    }
    for (ta, tb) in a.trait_args.iter().zip(&b.trait_args) {
        let ua = subst_ty(&resolve_hir_type(hir, ta), &args_a);
        let ub = subst_ty(&resolve_hir_type(hir, tb), &args_b);
        if !tctx.unify(&ua, &ub) {
            return false;
        }
    }
    true
}

/// Checks whether concrete type `ty` satisfies canonical trait `trait_id` (optionally
/// matching `trait_args`) via direct, generic, conditional, or blanket impls.
pub(crate) fn find_matching_impl<'a>(
    hir: &'a HirModule,
    ty: &Ty,
    trait_id: DefId,
    trait_args: &[Ty],
    active_bounds: &ActiveBounds,
) -> Option<(&'a HirImpl, Vec<Ty>)> {
    let mut visited = HashSet::new();
    find_impl_inner(hir, ty, trait_id, trait_args, active_bounds, &mut visited, 0)
}

fn find_impl_inner<'a>(
    hir: &'a HirModule,
    ty: &Ty,
    trait_id: DefId,
    trait_args: &[Ty],
    active_bounds: &ActiveBounds,
    visited: &mut HashSet<(DefId, String)>,
    depth: usize,
) -> Option<(&'a HirImpl, Vec<Ty>)> {
    if depth > 16 || pending_input(ty) || trait_args.iter().any(pending_input) {
        return None;
    }
    let args_key: String = trait_args
        .iter()
        .map(|a| a.display(hir))
        .collect::<Vec<_>>()
        .join(",");
    let key = (trait_id, format!("{}<{args_key}>", ty.display(hir)));
    if !visited.insert(key.clone()) {
        return None;
    }
    let mut result = None;
    for imp in &hir.impls {
        if imp.trait_id != Some(trait_id) {
            continue;
        }
        if !trait_args.is_empty() && imp.trait_args.len() != trait_args.len() {
            continue;
        }
        let mut tctx = TypeCtx::new();
        let (fresh_args, _) = freshen_impl(&mut tctx, &imp.generics);
        let target = subst_ty(&resolve_hir_type(hir, &imp.target), &fresh_args);
        if !tctx.unify(&target, ty) {
            continue;
        }
        let mut args_ok = true;
        for (imp_arg, want) in imp.trait_args.iter().zip(trait_args) {
            let resolved_arg = subst_ty(&resolve_hir_type(hir, imp_arg), &fresh_args);
            if !tctx.unify(&resolved_arg, want) {
                args_ok = false;
                break;
            }
        }
        if !args_ok {
            continue;
        }
        let concrete_args: Vec<Ty> = fresh_args.iter().map(|a| tctx.zonk(a, true)).collect();
        let mut bounds_ok = true;
        for (gp, arg_ty) in imp.generics.iter().zip(&concrete_args) {
            if gp.is_const {
                continue;
            }
            for (bi, bname) in gp.bounds.iter().enumerate() {
                let bid = gp
                    .bound_ids
                    .get(bi)
                    .copied()
                    .flatten()
                    .or_else(|| hir.symbols.get(bname).copied().filter(|id| hir.traits.contains_key(id)));
                if !type_satisfies_bound_inner(
                    hir,
                    arg_ty,
                    bid,
                    bname,
                    active_bounds,
                    visited,
                    depth + 1,
                ) {
                    bounds_ok = false;
                    break;
                }
            }
            if !bounds_ok {
                break;
            }
        }
        if bounds_ok {
            result = Some((imp, concrete_args));
            break;
        }
    }
    visited.remove(&key);
    result
}

/// Checks whether `ty` satisfies a single trait bound `(trait_id_opt, trait_name)`
/// using active type-parameter bounds, built-in traits, `Send`/`Sync`, and
/// direct/generic/conditional/blanket `impl` blocks.
pub(crate) fn type_satisfies_bound(
    hir: &HirModule,
    ty: &Ty,
    trait_id: Option<DefId>,
    trait_name: &str,
    active_bounds: &ActiveBounds,
) -> bool {
    let mut visited = HashSet::new();
    type_satisfies_bound_inner(hir, ty, trait_id, trait_name, active_bounds, &mut visited, 0)
}

fn type_satisfies_bound_inner(
    hir: &HirModule,
    ty: &Ty,
    trait_id: Option<DefId>,
    trait_name: &str,
    active_bounds: &ActiveBounds,
    visited: &mut HashSet<(DefId, String)>,
    depth: usize,
) -> bool {
    if depth > 16 {
        return false;
    }
    if trait_id.is_none() {
        if trait_name == "Copy" {
            return match ty {
                Ty::TypeParam(index, _) => active_bounds.get(index).is_some_and(|bounds| {
                    bounds
                        .iter()
                        .any(|(id, name, _)| id.is_none() && matches!(name.as_str(), "Copy" | "Ord"))
                }),
                _ => ty.is_copy(hir),
            };
        }
        if trait_name == "Ord" {
            return match ty {
                Ty::TypeParam(index, _) => active_bounds.get(index).is_some_and(|bounds| {
                    bounds
                        .iter()
                        .any(|(id, name, _)| id.is_none() && name == "Ord")
                }),
                _ => matches!(ty, Ty::Int(_) | Ty::Bool),
            };
        }
        if trait_name == "Send" || trait_name == "Sync" {
            let boundary = if trait_name == "Send" {
                t12::Boundary::Transfer
            } else {
                t12::Boundary::Scoped
            };
            let mut tv = HashSet::new();
            let mut missing_param = false;
            let err = t12::transfer_error(hir, ty, boundary, &mut tv, &mut |idx, req| {
                if !active_bounds_satisfy_transfer(hir, active_bounds, idx, req) {
                    missing_param = true;
                }
            });
            return err.is_none() && !missing_param;
        }
    }
    if let Ty::TypeParam(tp_idx, _) = ty {
        let Some(bounds) = active_bounds.get(tp_idx) else {
            return false;
        };
        let mut expanded = bounds.clone();
        let mut seen: HashSet<DefId> = bounds.iter().filter_map(|(id, _, _)| *id).collect();
        let mut cursor = 0usize;
        while cursor < expanded.len() {
            let (id_opt, name, sp) = expanded[cursor].clone();
            cursor += 1;
            if id_opt == trait_id && name == trait_name {
                return true;
            }
            if let Some(tid) = id_opt {
                let Some(tr) = hir.traits.get(&tid) else {
                    continue;
                };
                for b in &tr.builtin_supertraits {
                    expanded.push((None, b.clone(), sp));
                }
                for &sid in &tr.supertrait_ids {
                    if seen.insert(sid) {
                        let sname = hir.traits.get(&sid).map_or("?", |t| t.name.as_str());
                        expanded.push((Some(sid), sname.to_owned(), sp));
                    }
                }
                for sname in &tr.supertraits {
                    if let Some(&sid) = hir
                        .symbols
                        .get(sname)
                        .filter(|id| hir.traits.contains_key(id))
                    {
                        if seen.insert(sid) {
                            expanded.push((Some(sid), sname.clone(), sp));
                        }
                    }
                }
            }
        }
        return false;
    }
    if let Some(tid) = trait_id {
        if find_impl_inner(hir, ty, tid, &[], active_bounds, visited, depth).is_some() {
            return true;
        }
    }
    matches!(ty, Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Str)
        && trait_id.is_none()
        && matches!(
            trait_name,
            "Ord" | "Eq" | "Copy" | "Clone" | "Hash" | "Default"
        )
}

/// Resolves a method `method` for `ty` under `trait_id`, falling back to a default
/// method body declared on the trait when the matching `impl` omits it.
pub(crate) fn resolve_trait_method_impl(
    hir: &HirModule,
    ty: &Ty,
    trait_id: DefId,
    method: &str,
    active_bounds: &ActiveBounds,
) -> Option<(DefId, Vec<Ty>)> {
    let (imp, impl_args) = find_matching_impl(hir, ty, trait_id, &[], active_bounds)?;
    for &mid in &imp.methods {
        if let Some(mfn) = hir.fns.get(&mid) {
            if mfn.name == method {
                return Some((mid, impl_args));
            }
        }
    }
    let tr = hir.traits.get(&trait_id)?;
    for &tmid in &tr.methods {
        if let Some(mfn) = hir.fns.get(&tmid) {
            if mfn.name == method && mfn.body.is_some() {
                return Some((tmid, Vec::new()));
            }
        }
    }
    None
}

/// Resolves an associated type `name` on `ty` for `trait_id` (falling back to the trait default).
#[allow(dead_code)]
pub(crate) fn resolve_assoc_type(
    hir: &HirModule,
    ty: &Ty,
    trait_id: DefId,
    name: &str,
    gat_args: &[Ty],
    active_bounds: &ActiveBounds,
) -> Option<Ty> {
    if let Some((imp, impl_args)) = find_matching_impl(hir, ty, trait_id, &[], active_bounds) {
        if let Some(assoc) = imp.assoc_types.iter().find(|a| a.name == name) {
            if let Some(target) = &assoc.target {
                let mut combined = impl_args;
                combined.extend(gat_args.iter().cloned());
                let raw = resolve_hir_type(hir, target);
                return Some(subst_ty(&raw, &combined));
            }
        }
    }
    let tr = hir.traits.get(&trait_id)?;
    let assoc = tr.assoc_types.iter().find(|a| a.name == name)?;
    let default_target = assoc.target.as_ref()?;
    let raw = resolve_hir_type(hir, default_target);
    Some(subst_ty(&raw, gat_args))
}

/// Resolves an associated constant `name` on `ty` for `trait_id` (falling back to the trait default).
#[allow(dead_code)]
pub(crate) fn resolve_assoc_const(
    hir: &HirModule,
    ty: &Ty,
    trait_id: DefId,
    name: &str,
    active_bounds: &ActiveBounds,
) -> Option<(Ty, Option<i128>)> {
    if let Some((imp, impl_args)) = find_matching_impl(hir, ty, trait_id, &[], active_bounds) {
        if let Some(ac) = imp.assoc_consts.iter().find(|c| c.name == name) {
            let cty = subst_ty(&resolve_hir_type(hir, &ac.ty), &impl_args);
            return Some((cty, ac.integer));
        }
    }
    let tr = hir.traits.get(&trait_id)?;
    let ac = tr.assoc_consts.iter().find(|c| c.name == name)?;
    let cty = resolve_hir_type(hir, &ac.ty);
    Some((cty, ac.integer))
}

fn check_supertrait_cycle(
    hir: &HirModule,
    tid: DefId,
    visiting: &mut Vec<DefId>,
    done: &mut HashSet<DefId>,
    diags: &mut Vec<Diagnostic>,
) {
    if done.contains(&tid) {
        return;
    }
    if let Some(pos) = visiting.iter().position(|&id| id == tid) {
        let Some(tr) = hir.traits.get(&tid) else {
            return;
        };
        let cycle: Vec<&str> = visiting[pos..]
            .iter()
            .filter_map(|id| hir.traits.get(id).map(|t| t.name.as_str()))
            .collect();
        diags.push(
            Diagnostic::error(format!(
                "cyclic supertrait hierarchy involving `{}` ({})",
                tr.name,
                cycle.join(" -> ")
            ))
            .with_code("E0318")
            .with_primary(tr.span, "supertrait cycle detected here"),
        );
        return;
    }
    visiting.push(tid);
    if let Some(tr) = hir.traits.get(&tid) {
        for &sid in &tr.supertrait_ids {
            check_supertrait_cycle(hir, sid, visiting, done, diags);
        }
    }
    visiting.pop();
    done.insert(tid);
}

fn validate_impl_against_trait(
    hir: &HirModule,
    imp: &HirImpl,
    tr: &HirTrait,
    diags: &mut Vec<Diagnostic>,
) {
    let target_ty = resolve_hir_type(hir, &imp.target);
    let target_name = target_ty.display(hir);
    let mut active_bounds: ActiveBounds = HashMap::new();
    for gp in &imp.generics {
        let bs = gp
            .bounds
            .iter()
            .enumerate()
            .map(|(i, n)| (gp.bound_ids.get(i).copied().flatten(), n.clone(), gp.span))
            .collect();
        active_bounds.insert(gp.index, bs);
    }

    // 1. Verify required supertraits (and builtin Send/Sync bounds on concrete and generic impls).
    if !matches!(target_ty, Ty::Error | Ty::TypeParam(..)) {
        for bname in &tr.builtin_supertraits {
            if !type_satisfies_bound(hir, &target_ty, None, bname, &active_bounds) {
                let code = if matches!(bname.as_str(), "Send" | "Sync") {
                    "E0425"
                } else {
                    "E0318"
                };
                diags.push(
                    Diagnostic::error(format!(
                        "type `{target_name}` does not satisfy `{bname}` required by trait `{}`",
                        tr.name
                    ))
                    .with_code(code)
                    .with_primary(imp.span, format!("`{target_name}` is not `{bname}`"))
                    .with_secondary(tr.span, format!("trait `{}` requires `{bname}`", tr.name)),
                );
            }
        }
    }
    for (i, &sid) in tr.supertrait_ids.iter().enumerate() {
        let sname = hir.traits.get(&sid).map_or("?", |t| t.name.as_str());
        if !type_satisfies_bound(hir, &target_ty, Some(sid), sname, &active_bounds) {
            let sp = tr.supertrait_spans.get(i).copied().unwrap_or(tr.span);
            diags.push(
                Diagnostic::error(format!(
                    "type `{target_name}` must implement supertrait `{sname}` required by `{}`",
                    tr.name
                ))
                .with_code("E0318")
                .with_primary(imp.span, format!("`{target_name}` does not implement `{sname}`"))
                .with_secondary(sp, format!("supertrait `{sname}` required here"))
                .with_help(format!("add `impl {sname} for {target_name} {{ ... }}`")),
            );
        }
    }

    // 2. Verify all required methods (those without default bodies) are present.
    for &tmid in &tr.methods {
        let Some(tfn) = hir.fns.get(&tmid) else {
            continue;
        };
        let impl_method = imp
            .methods
            .iter()
            .find_map(|id| hir.fns.get(id).filter(|f| f.name == tfn.name));
        match impl_method {
            None if tfn.body.is_none() => {
                diags.push(
                    Diagnostic::error(format!(
                        "missing required trait method `{}` in `impl {} for {target_name}`",
                        tfn.name, tr.name
                    ))
                    .with_code("E0318")
                    .with_primary(imp.span, format!("missing method `{}`", tfn.name))
                    .with_secondary(tfn.span, format!("method `{}` declared here", tfn.name)),
                );
            }
            Some(ifn) => {
                if ifn.params.len() != tfn.params.len() {
                    diags.push(
                        Diagnostic::error(format!(
                            "method `{}` in `impl {} for {target_name}` has {} parameter(s), trait expects {}",
                            ifn.name, tr.name, ifn.params.len(), tfn.params.len()
                        ))
                        .with_code("E0309")
                        .with_primary(ifn.span, "parameter count mismatch")
                        .with_secondary(tfn.span, "trait signature declared here"),
                    );
                } else {
                    let mut trait_arg_tys: Vec<Ty> = imp
                        .trait_args
                        .iter()
                        .map(|t| resolve_hir_type(hir, t))
                        .collect();
                    for gp in tr.generics.iter().skip(trait_arg_tys.len()) {
                        if let Some(def_ty) = &gp.default_ty {
                            let resolved = subst_ty(&resolve_hir_type(hir, def_ty), &trait_arg_tys);
                            trait_arg_tys.push(resolved);
                        }
                    }
                    let tr_gen_len = tr.generics.len();
                    let subst_sig_ty = |hty: &HirType| -> Ty {
                        let raw = resolve_hir_type(hir, hty);
                        let with_self = crate::checker::traits::subst_trait_self_ty(
                            &raw,
                            tr.def_id,
                            &target_ty,
                        );
                        subst_trait_params(&with_self, &trait_arg_tys, tr_gen_len)
                    };
                    for (ip, tp) in ifn.params.iter().zip(&tfn.params) {
                        if ip.mode != tp.mode {
                            diags.push(
                                Diagnostic::error(format!(
                                    "method `{}` parameter `{}` mode does not match trait `{}`",
                                    ifn.name, ip.name, tr.name
                                ))
                                .with_code("E0301")
                                .with_primary(ip.span, "parameter passing mode mismatch")
                                .with_secondary(tp.span, "trait parameter declared here"),
                            );
                        } else if !(ip.is_self && tp.is_self) {
                            let actual = ip.ty.as_ref().map(|t| resolve_hir_type(hir, t)).unwrap_or(Ty::Error);
                            let expected = tp.ty.as_ref().map(subst_sig_ty).unwrap_or(Ty::Error);
                            let mut tctx = TypeCtx::new();
                            if !tctx.unify(&actual, &expected) {
                                diags.push(
                                    Diagnostic::error(format!(
                                        "method `{}` parameter `{}` has type `{}`, trait `{}` expects `{}`",
                                        ifn.name,
                                        ip.name,
                                        actual.display(hir),
                                        tr.name,
                                        expected.display(hir)
                                    ))
                                    .with_code("E0301")
                                    .with_primary(ip.span, "parameter type mismatch")
                                    .with_secondary(tp.span, "trait parameter declared here"),
                                );
                            }
                        }
                    }
                    let actual_ret = ifn.ret.as_ref().map(|t| resolve_hir_type(hir, t)).unwrap_or(Ty::Unit);
                    let expected_ret = tfn.ret.as_ref().map(subst_sig_ty).unwrap_or(Ty::Unit);
                    let mut tctx = TypeCtx::new();
                    if !tctx.unify(&actual_ret, &expected_ret) {
                        diags.push(
                            Diagnostic::error(format!(
                                "method `{}` returns `{}`, trait `{}` expects `{}`",
                                ifn.name,
                                actual_ret.display(hir),
                                tr.name,
                                expected_ret.display(hir)
                            ))
                            .with_code("E0301")
                            .with_primary(ifn.span, "return type mismatch")
                            .with_secondary(tfn.span, "trait return type declared here"),
                        );
                    }
                    if !slime_syntax::cleanup::is_drop_trait_name(&tr.name) {
                        for cap in &ifn.needs {
                            if !tfn.needs.contains(cap) {
                                diags.push(
                                    Diagnostic::error(format!(
                                        "method `{}` in `impl {} for {target_name}` requires capability `{cap}` not declared by trait `{}`",
                                        ifn.name, tr.name, tr.name
                                    ))
                                    .with_code("E0315")
                                    .with_primary(ifn.span, format!("undeclared capability `{cap}`"))
                                    .with_secondary(tfn.span, "trait method signature declared here"),
                                );
                            }
                        }
                    }
                }
            }
            None => {}
        }
    }

    // 3. Reject unknown methods not declared on the trait.
    for &mid in &imp.methods {
        let Some(ifn) = hir.fns.get(&mid) else {
            continue;
        };
        let known = tr
            .methods
            .iter()
            .any(|tmid| hir.fns.get(tmid).is_some_and(|tf| tf.name == ifn.name));
        if !known {
            diags.push(
                Diagnostic::error(format!(
                    "method `{}` is not a member of trait `{}`",
                    ifn.name, tr.name
                ))
                .with_code("E0318")
                .with_primary(ifn.span, "not declared in trait")
                .with_secondary(tr.span, format!("trait `{}` declared here", tr.name)),
            );
        }
    }

    // 4. Verify required associated types and bounds.
    for tat in &tr.assoc_types {
        let provided = imp.assoc_types.iter().find(|a| a.name == tat.name);
        match provided {
            None if tat.target.is_none() => {
                diags.push(
                    Diagnostic::error(format!(
                        "missing associated type `{}` in `impl {} for {target_name}`",
                        tat.name, tr.name
                    ))
                    .with_code("E0318")
                    .with_primary(imp.span, format!("missing `type {}`", tat.name))
                    .with_secondary(tat.span, "associated type declared here"),
                );
            }
            Some(pat) => {
                if pat.generics.len() != tat.generics.len() {
                    diags.push(
                        Diagnostic::error(format!(
                            "associated type `{}` expects {} generic parameter(s), found {}",
                            tat.name,
                            tat.generics.len(),
                            pat.generics.len()
                        ))
                        .with_code("E0309")
                        .with_primary(pat.span, "generic parameter count mismatch")
                        .with_secondary(tat.span, "associated type declared here"),
                    );
                }
                if let Some(target) = &pat.target {
                    let concrete = resolve_hir_type(hir, target);
                    if !matches!(concrete, Ty::Error | Ty::TypeParam(..)) {
                        for (bi, bname) in tat.bounds.iter().enumerate() {
                            let bid = tat.bound_ids.get(bi).copied().flatten();
                            if !type_satisfies_bound(hir, &concrete, bid, bname, &active_bounds) {
                                diags.push(
                                    Diagnostic::error(format!(
                                        "associated type `{}` = `{}` does not satisfy bound `{bname}`",
                                        tat.name,
                                        concrete.display(hir)
                                    ))
                                    .with_code("E0318")
                                    .with_primary(pat.span, format!("bound `{bname}` not satisfied"))
                                    .with_secondary(tat.span, "bound required here"),
                                );
                            }
                        }
                    }
                }
            }
            None => {}
        }
    }

    // 4b. Reject unknown associated types not declared on the trait.
    for pat in &imp.assoc_types {
        if !tr.assoc_types.iter().any(|tat| tat.name == pat.name) {
            diags.push(
                Diagnostic::error(format!(
                    "associated type `{}` is not a member of trait `{}`",
                    pat.name, tr.name
                ))
                .with_code("E0318")
                .with_primary(pat.span, "not declared in trait")
                .with_secondary(tr.span, format!("trait `{}` declared here", tr.name)),
            );
        }
    }

    // 5. Verify required associated constants, types, and reject unknown constants.
    for tac in &tr.assoc_consts {
        match imp.assoc_consts.iter().find(|c| c.name == tac.name) {
            None if tac.value.is_none() => {
                diags.push(
                    Diagnostic::error(format!(
                        "missing associated constant `{}` in `impl {} for {target_name}`",
                        tac.name, tr.name
                    ))
                    .with_code("E0318")
                    .with_primary(imp.span, format!("missing `const {}`", tac.name))
                    .with_secondary(tac.span, "associated constant declared here"),
                );
            }
            Some(pac) => {
                let actual_ty = resolve_hir_type(hir, &pac.ty);
                let expected_ty = resolve_hir_type(hir, &tac.ty);
                let mut tctx = TypeCtx::new();
                if !tctx.unify(&actual_ty, &expected_ty) {
                    diags.push(
                        Diagnostic::error(format!(
                            "associated constant `{}` has type `{}`, trait `{}` expects `{}`",
                            pac.name,
                            actual_ty.display(hir),
                            tr.name,
                            expected_ty.display(hir)
                        ))
                        .with_code("E0301")
                        .with_primary(pac.span, "associated constant type mismatch")
                        .with_secondary(tac.span, "trait constant declared here"),
                    );
                }
            }
            None => {}
        }
    }
    for pac in &imp.assoc_consts {
        if !tr.assoc_consts.iter().any(|tac| tac.name == pac.name) {
            diags.push(
                Diagnostic::error(format!(
                    "associated constant `{}` is not a member of trait `{}`",
                    pac.name, tr.name
                ))
                .with_code("E0318")
                .with_primary(pac.span, "not declared in trait")
                .with_secondary(tr.span, format!("trait `{}` declared here", tr.name)),
            );
        }
    }
}

fn subst_trait_params(ty: &Ty, trait_args: &[Ty], tr_gen_len: usize) -> Ty {
    if tr_gen_len == 0 || trait_args.is_empty() {
        return ty.clone();
    }
    match ty {
        Ty::TypeParam(idx, _) if (*idx as usize) < tr_gen_len => {
            trait_args.get(*idx as usize).cloned().unwrap_or_else(|| ty.clone())
        }
        Ty::Option(t) => Ty::Option(Box::new(subst_trait_params(t, trait_args, tr_gen_len))),
        Ty::Result(a, b) => Ty::Result(
            Box::new(subst_trait_params(a, trait_args, tr_gen_len)),
            Box::new(subst_trait_params(b, trait_args, tr_gen_len)),
        ),
        Ty::VecList(t) => Ty::VecList(Box::new(subst_trait_params(t, trait_args, tr_gen_len))),
        Ty::Slice(t) => Ty::Slice(Box::new(subst_trait_params(t, trait_args, tr_gen_len))),
        Ty::Array(t, n) => Ty::Array(Box::new(subst_trait_params(t, trait_args, tr_gen_len)), n.clone()),
        Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| subst_trait_params(t, trait_args, tr_gen_len)).collect()),
        Ty::Named(id, args) => Ty::Named(
            *id,
            args.iter().map(|a| subst_trait_params(a, trait_args, tr_gen_len)).collect(),
        ),
        other => other.clone(),
    }
}

fn resolve_trait_through_aliases(hir: &HirModule, mut tid: DefId) -> Option<DefId> {
    for _ in 0..16 {
        if hir.traits.contains_key(&tid) {
            return Some(tid);
        }
        let alias = hir.type_aliases.get(&tid)?;
        let target = alias.target.as_ref()?;
        match &target.kind {
            HirTypeKind::Named { res: Resolution::Def(next), .. } => tid = *next,
            _ => return None,
        }
    }
    None
}

fn check_type_for_object_safety(
    hir: &HirModule,
    hty: &HirType,
    diags: &mut Vec<Diagnostic>,
) {
    match &hty.kind {
        HirTypeKind::Named { res: Resolution::Builtin(sym), args, .. } => {
            if matches!(
                sym,
                slime_hir::BuiltinSym::DynTrait | slime_hir::BuiltinSym::Box
            ) {
                if let Some(arg0) = args.first() {
                    let target_tid = match &arg0.kind {
                        HirTypeKind::Named { res: Resolution::Def(tid), .. } => {
                            resolve_trait_through_aliases(hir, *tid)
                        }
                        HirTypeKind::Named {
                            res: Resolution::Builtin(slime_hir::BuiltinSym::DynTrait),
                            args: inner_args,
                            ..
                        } => match inner_args.first().map(|a| &a.kind) {
                            Some(HirTypeKind::Named { res: Resolution::Def(tid), .. }) => {
                                resolve_trait_through_aliases(hir, *tid)
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(tid) = target_tid {
                        if let Some(diag) = t10::check_object_safety(hir, tid, hty.span) {
                            diags.push(diag);
                        }
                    }
                }
            }
            for a in args {
                check_type_for_object_safety(hir, a, diags);
            }
        }
        HirTypeKind::Named { args, .. } => {
            for a in args {
                check_type_for_object_safety(hir, a, diags);
            }
        }
        HirTypeKind::Tuple(ts) => {
            for t in ts {
                check_type_for_object_safety(hir, t, diags);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => {
            check_type_for_object_safety(hir, elem, diags);
        }
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, p) in params {
                check_type_for_object_safety(hir, p, diags);
            }
            check_type_for_object_safety(hir, ret, diags);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

impl Checker<'_> {
    /// Validates trait hierarchy cycles, coherence/overlap across all impls (including
    /// blanket and conditional impls), supertrait requirements, impl completeness,
    /// and object eligibility on declared `dyn Trait` / `Box<dyn Trait>` types.
    pub(crate) fn validate_trait_contracts(&mut self) {
        let mut diags = Vec::new();

        // Supertrait cycles.
        let mut trait_ids: Vec<DefId> = self.hir.traits.keys().copied().collect();
        trait_ids.sort();
        let mut visiting = Vec::new();
        let mut done = HashSet::new();
        for tid in trait_ids {
            check_supertrait_cycle(self.hir, tid, &mut visiting, &mut done, &mut diags);
        }

        // Coherence & overlap: group impls by canonical trait DefId, then test every pair.
        let mut by_trait: HashMap<DefId, Vec<&HirImpl>> = HashMap::new();
        for imp in &self.hir.impls {
            if let Some(tid) = imp.trait_id {
                by_trait.entry(tid).or_default().push(imp);
            }
        }
        let mut trait_groups: Vec<_> = by_trait.into_iter().collect();
        trait_groups.sort_by_key(|(tid, _)| tid.0);
        for (trait_id, impls) in trait_groups {
            let trait_name = self.hir.def(trait_id).map(|d| d.name.as_str()).unwrap_or("?");
            for i in 0..impls.len() {
                for j in (i + 1)..impls.len() {
                    if impl_heads_overlap(self.hir, impls[i], impls[j]) {
                        let target_name = resolve_hir_type(self.hir, &impls[j].target).display(self.hir);
                        diags.push(
                            Diagnostic::error(format!(
                                "conflicting implementation of trait `{trait_name}` for type `{target_name}`"
                            ))
                            .with_code("E0316")
                            .with_primary(impls[j].span, "conflicting implementation here")
                            .with_secondary(impls[i].span, "first implementation here")
                            .with_help(format!(
                                "remove or narrow one of the overlapping `impl {trait_name}` blocks"
                            )),
                        );
                    }
                }
            }
        }

        // Supertraits & completeness.
        for imp in &self.hir.impls {
            if let Some(tid) = imp.trait_id {
                if let Some(tr) = self.hir.traits.get(&tid) {
                    validate_impl_against_trait(self.hir, imp, tr, &mut diags);
                }
            }
        }

        // Object eligibility in all declared signatures/fields/variants.
        for f in self.hir.fns.values() {
            for p in &f.params {
                if let Some(ty) = &p.ty {
                    check_type_for_object_safety(self.hir, ty, &mut diags);
                }
            }
            if let Some(ret) = &f.ret {
                check_type_for_object_safety(self.hir, ret, &mut diags);
            }
        }
        for s in self.hir.structs.values() {
            for field in &s.fields {
                check_type_for_object_safety(self.hir, &field.ty, &mut diags);
            }
        }
        for e in self.hir.enums.values() {
            for v in &e.variants {
                match &v.kind {
                    slime_hir::HirVariantKind::Unit => {}
                    slime_hir::HirVariantKind::Tuple(ts) => {
                        for t in ts {
                            check_type_for_object_safety(self.hir, t, &mut diags);
                        }
                    }
                    slime_hir::HirVariantKind::Struct(fs) => {
                        for f in fs {
                            check_type_for_object_safety(self.hir, &f.ty, &mut diags);
                        }
                    }
                }
            }
        }

        for d in diags {
            self.diagnostics.push(d);
        }
    }
}
