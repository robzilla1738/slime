//! T10 semantic helpers: acyclic `Shared<T>`, `dyn Trait`/`Box<dyn Trait>`, stored closures,
//! operator traits, `From` conversion on `?`, and fused iterator chains.

use std::collections::HashSet;

use slime_hir::{DefId, HirModule, Resolution};
use slime_syntax::ast::ParamMode;

use crate::checker::{resolve_hir_type, Checker};
use crate::ty::{subst_ty, ClosureKind, InferKind, IntTy, Ty};

/// Checks whether `ty` contains any interior mutability forbidden inside acyclic `Shared<T>`.
///
/// Rejects `MutView`, raw `MutPtr`, and nominal types named `Lock`, `Atomic*`, or `MutPtr`
/// recursively (making `Shared<T>` reference cycles unconstructible in safe Slime).
pub(super) fn contains_interior_mutability(hir: &HirModule, ty: &Ty) -> Option<String> {
    let mut visited = HashSet::new();
    interior_mut_inner(hir, ty, &mut visited)
}

fn interior_mut_inner(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> Option<String> {
    match ty {
        Ty::MutView(_) => Some("mutable view `mut ...`".to_owned()),
        Ty::MutPtr(_) => Some("raw mutable pointer `MutPtr<T>`".to_owned()),
        Ty::Lock(_) => Some("interior lock `Lock<T>`".to_owned()),
        Ty::OnceLock(inner) => once_lock_cycle_rejection(hir, inner, visited),
        Ty::Chan(_) => Some("mutable channel `Chan<T>`".to_owned()),
        Ty::BuiltinHandle(h) => Some(format!("`@linear` handle `{}`", h.name())),
        Ty::RecvState(t) | Ty::SendOwnedResult(t) | Ty::RecvWaitResult(t) | Ty::SendWaitResult(t) => {
            interior_mut_inner(hir, t, visited)
        }
        Ty::WaitEvent(_) => Some("`@linear` handle `TcpStream`".to_owned()),
        Ty::AtomicU64 | Ty::AtomicBool => Some("atomic cell".to_owned()),
        Ty::Named(did, args) => {
            if let Some(s) = hir.structs.get(did) {
                if is_mutable_interior_name(&s.name) {
                    return Some(format!("`{}`", s.name));
                }
                if !visited.insert(*did) {
                    return None;
                }
                for f in &s.fields {
                    let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                    if let Some(why) = interior_mut_inner(hir, &fty, visited) {
                        visited.remove(did);
                        return Some(why);
                    }
                }
                visited.remove(did);
            } else if let Some(e) = hir.enums.get(did) {
                if is_mutable_interior_name(&e.name) {
                    return Some(format!("`{}`", e.name));
                }
                if !visited.insert(*did) {
                    return None;
                }
                for v in &e.variants {
                    let payload_tys: Vec<Ty> = match &v.kind {
                        slime_hir::HirVariantKind::Unit => Vec::new(),
                        slime_hir::HirVariantKind::Tuple(ts) => {
                            ts.iter().map(|t| subst_ty(&resolve_hir_type(hir, t), args)).collect()
                        }
                        slime_hir::HirVariantKind::Struct(fs) => {
                            fs.iter().map(|f| subst_ty(&resolve_hir_type(hir, &f.ty), args)).collect()
                        }
                    };
                    for pty in &payload_tys {
                        if let Some(why) = interior_mut_inner(hir, pty, visited) {
                            visited.remove(did);
                            return Some(why);
                        }
                    }
                }
                visited.remove(did);
            }
            for a in args {
                if let Some(why) = interior_mut_inner(hir, a, visited) {
                    return Some(why);
                }
            }
            None
        }
        Ty::Option(t) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t) | Ty::Set(t)
        | Ty::Array(t, _) | Ty::Slice(t) | Ty::View(t) | Ty::Owned(t) | Ty::Shared(t) | Ty::Weak(t) | Ty::Box(t) => {
            interior_mut_inner(hir, t, visited)
        }
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            interior_mut_inner(hir, a, visited).or_else(|| interior_mut_inner(hir, b, visited))
        }
        Ty::Tuple(ts) => ts.iter().find_map(|t| interior_mut_inner(hir, t, visited)),
        Ty::Closure { kind: ClosureKind::FnMut, .. } => Some("mutable closure `FnMut`".to_owned()),
        Ty::Closure { kind: ClosureKind::FnOnce, .. } => Some("consuming closure `FnOnce`".to_owned()),
        Ty::DynTrait(_) => Some("borrowed trait object `dyn ...`".to_owned()),
        Ty::BoxDyn(_) => Some("erased heap trait object `Box<dyn ...>`".to_owned()),
        _ => None,
    }
}

fn is_mutable_interior_name(name: &str) -> bool {
    matches!(name, "Lock" | "MutPtr" | "Cell" | "RefCell" | "Mutex")
        || name.starts_with("Atomic")
}

/// A `OnceLock<T>` inside `Shared<T>` cannot form reference cycles as long as `T` itself
/// contains no shared/weak/once/interior-mutability/erased-callable indirection.
fn once_lock_cycle_rejection(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> Option<String> {
    match ty {
        Ty::Shared(_) | Ty::Weak(_) => {
            Some("`OnceLock<T>` inside `Shared` cannot hold `Shared`/`Weak` (cycle risk)".to_owned())
        }
        Ty::OnceLock(_) => {
            Some("nested `OnceLock<T>` inside `Shared<OnceLock<...>>`".to_owned())
        }
        Ty::Closure { .. } | Ty::Fn { .. } => {
            Some("closure inside `Shared<OnceLock<...>>`".to_owned())
        }
        Ty::Infer(_) => {
            Some("unannotated `OnceLock<T>` inside `Shared` (specify `Shared<OnceLock<T>>`)".to_owned())
        }
        Ty::Option(t) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t) | Ty::Set(t)
        | Ty::Array(t, _) | Ty::Slice(t) | Ty::View(t) | Ty::Owned(t) | Ty::Box(t) => {
            once_lock_cycle_rejection(hir, t, visited)
        }
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            once_lock_cycle_rejection(hir, a, visited)
                .or_else(|| once_lock_cycle_rejection(hir, b, visited))
        }
        Ty::Tuple(ts) => ts.iter().find_map(|t| once_lock_cycle_rejection(hir, t, visited)),
        Ty::Named(did, args) => {
            if let Some(why) = interior_mut_inner(hir, ty, visited) {
                return Some(why);
            }
            if !visited.insert(*did) {
                return None;
            }
            let found = hir.structs.get(did).and_then(|s| {
                s.fields.iter().find_map(|f| {
                    let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                    once_lock_cycle_rejection(hir, &fty, visited)
                })
            }).or_else(|| {
                hir.enums.get(did).and_then(|e| {
                    e.variants.iter().find_map(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => None,
                        slime_hir::HirVariantKind::Tuple(ts) => ts.iter().find_map(|t| {
                            once_lock_cycle_rejection(hir, &subst_ty(&resolve_hir_type(hir, t), args), visited)
                        }),
                        slime_hir::HirVariantKind::Struct(fs) => fs.iter().find_map(|f| {
                            once_lock_cycle_rejection(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)
                        }),
                    })
                })
            });
            visited.remove(did);
            found.or_else(|| args.iter().find_map(|a| once_lock_cycle_rejection(hir, a, visited)))
        }
        _ => interior_mut_inner(hir, ty, visited),
    }
}

/// Returns `true` if `ty` directly or transitively stores a borrowed `dyn Trait` fat pointer.
pub(super) fn contains_dyn_trait(hir: &HirModule, ty: &Ty) -> bool {
    let mut visited = HashSet::new();
    dyn_trait_inner(hir, ty, &mut visited)
}

fn dyn_trait_inner(hir: &HirModule, ty: &Ty, visited: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::DynTrait(_) => true,
        Ty::Option(t) | Ty::Array(t, _) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t)
        | Ty::Set(t) | Ty::Slice(t) | Ty::View(t) | Ty::MutView(t) | Ty::Owned(t) | Ty::Shared(t) | Ty::Weak(t) | Ty::Box(t) => {
            dyn_trait_inner(hir, t, visited)
        }
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            dyn_trait_inner(hir, a, visited) || dyn_trait_inner(hir, b, visited)
        }
        Ty::Tuple(ts) => ts.iter().any(|t| dyn_trait_inner(hir, t, visited)),
        Ty::Named(did, args) => {
            if !visited.insert(*did) {
                return false;
            }
            let found = hir.structs.get(did).is_some_and(|s| {
                s.fields.iter().any(|f| {
                    dyn_trait_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)
                })
            }) || hir.enums.get(did).is_some_and(|e| {
                e.variants.iter().any(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => false,
                    slime_hir::HirVariantKind::Tuple(ts) => ts
                        .iter()
                        .any(|t| dyn_trait_inner(hir, &subst_ty(&resolve_hir_type(hir, t), args), visited)),
                    slime_hir::HirVariantKind::Struct(fs) => fs
                        .iter()
                        .any(|f| dyn_trait_inner(hir, &subst_ty(&resolve_hir_type(hir, &f.ty), args), visited)),
                })
            });
            visited.remove(did);
            found || args.iter().any(|a| dyn_trait_inner(hir, a, visited))
        }
        _ => false,
    }
}

/// Returns a short label if `ty` requires heap/runtime dispatch forbidden in `@no_alloc` / `@gpu`.
pub(super) fn t10_heap_feature_name(hir: &HirModule, ty: &Ty) -> Option<&'static str> {
    let mut visited = HashSet::new();
    heap_feature_inner(hir, ty, &mut visited)
}

fn heap_feature_inner(
    hir: &HirModule,
    ty: &Ty,
    visited: &mut HashSet<DefId>,
) -> Option<&'static str> {
    match ty {
        Ty::Shared(_) => Some("Shared<T>"),
        Ty::Weak(_) => Some("Weak<T>"),
        Ty::OnceLock(_) => Some("OnceLock<T>"),
        Ty::Box(_) => Some("Box<T>"),
        Ty::BoxDyn(_) => Some("Box<dyn Trait>"),
        Ty::Closure { .. } => Some("stored closure (Fn/FnMut/FnOnce)"),
        Ty::Option(t) | Ty::Array(t, _) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t)
        | Ty::Set(t) | Ty::Slice(t) | Ty::View(t) | Ty::MutView(t) | Ty::Owned(t) => {
            heap_feature_inner(hir, t, visited)
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            heap_feature_inner(hir, a, visited).or_else(|| heap_feature_inner(hir, b, visited))
        }
        Ty::Tuple(ts) => ts.iter().find_map(|t| heap_feature_inner(hir, t, visited)),
        Ty::Named(did, args) => {
            if !visited.insert(*did) {
                return None;
            }
            let found = if let Some(s) = hir.structs.get(did) {
                s.fields.iter().find_map(|f| {
                    let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                    heap_feature_inner(hir, &fty, visited)
                })
            } else if let Some(e) = hir.enums.get(did) {
                e.variants.iter().find_map(|v| match &v.kind {
                    slime_hir::HirVariantKind::Unit => None,
                    slime_hir::HirVariantKind::Tuple(ts) => ts.iter().find_map(|t| {
                        let pty = subst_ty(&resolve_hir_type(hir, t), args);
                        heap_feature_inner(hir, &pty, visited)
                    }),
                    slime_hir::HirVariantKind::Struct(fs) => fs.iter().find_map(|f| {
                        let fty = subst_ty(&resolve_hir_type(hir, &f.ty), args);
                        heap_feature_inner(hir, &fty, visited)
                    }),
                })
            } else {
                None
            };
            visited.remove(did);
            found.or_else(|| args.iter().find_map(|a| heap_feature_inner(hir, a, visited)))
        }
        _ => None,
    }
}

/// Checks whether `trait_id` is object-safe for `dyn Trait` / `Box<dyn Trait>`.
pub(super) fn check_object_safety(
    hir: &HirModule,
    trait_id: DefId,
    use_span: slime_diagnostics::Span,
) -> Option<slime_diagnostics::Diagnostic> {
    let (all_traits, _) = crate::checker::traits::coherence::expand_trait_supertraits(hir, trait_id);
    let root_name = hir.traits.get(&trait_id).map_or("?", |t| t.name.as_str());
    for tid in all_traits {
        let Some(tr) = hir.traits.get(&tid) else {
            continue;
        };
        if !tr.assoc_consts.is_empty() {
            let cname = &tr.assoc_consts[0].name;
            return Some(
                slime_diagnostics::Diagnostic::error(format!(
                    "trait `{root_name}` cannot be made into a trait object because it has associated constant `{cname}`"
                ))
                .with_code("E0311")
                .with_primary(use_span, "trait is not object-safe")
                .with_secondary(tr.assoc_consts[0].span, "associated constant prevents dynamic dispatch"),
            );
        }
        if let Some(gat) = tr.assoc_types.iter().find(|a| !a.generics.is_empty()) {
            return Some(
                slime_diagnostics::Diagnostic::error(format!(
                    "trait `{root_name}` cannot be made into a trait object because associated type `{}` is generic",
                    gat.name
                ))
                .with_code("E0311")
                .with_primary(use_span, "trait is not object-safe")
                .with_secondary(gat.span, "generic associated type prevents dynamic dispatch"),
            );
        }
        for &mid in &tr.methods {
            let Some(mfn) = hir.fns.get(&mid) else {
                continue;
            };
            let has_self = mfn.params.first().is_some_and(|p| p.is_self || p.name == "self");
            if !has_self {
                return Some(
                    slime_diagnostics::Diagnostic::error(format!(
                        "trait `{root_name}` cannot be made into a trait object because method `{}` has no `self` receiver",
                        mfn.name
                    ))
                    .with_code("E0311")
                    .with_primary(use_span, "trait is not object-safe")
                    .with_secondary(mfn.span, "static associated function prevents dynamic dispatch"),
                );
            }
            if mfn.generics.len() > mfn.impl_generics_count {
                return Some(
                    slime_diagnostics::Diagnostic::error(format!(
                        "trait `{root_name}` cannot be made into a trait object because method `{}` is generic",
                        mfn.name
                    ))
                    .with_code("E0311")
                    .with_primary(use_span, "trait is not object-safe")
                    .with_secondary(mfn.span, "generic method prevents dynamic dispatch"),
                );
            }
            let mentions_self = |hty: &slime_hir::HirType| {
                hir_type_mentions_self(hty, tid)
            };
            let bad_param = mfn
                .params
                .iter()
                .skip(1)
                .any(|p| p.ty.as_ref().is_some_and(mentions_self));
            let bad_ret = mfn.ret.as_ref().is_some_and(mentions_self);
            if bad_param || bad_ret {
                return Some(
                    slime_diagnostics::Diagnostic::error(format!(
                        "trait `{root_name}` cannot be made into a trait object because method `{}` references `Self` outside its receiver",
                        mfn.name
                    ))
                    .with_code("E0311")
                    .with_primary(use_span, "trait is not object-safe")
                    .with_secondary(mfn.span, "`Self` in parameter or return prevents dynamic dispatch"),
                );
            }
        }
    }
    None
}

fn hir_type_mentions_self(hty: &slime_hir::HirType, trait_id: DefId) -> bool {
    match &hty.kind {
        slime_hir::HirTypeKind::Named { res, args, .. } => {
            matches!(res, Resolution::SelfType(Some(id)) if *id == trait_id)
                || matches!(res, Resolution::Def(id) if *id == trait_id)
                || args.iter().any(|a| hir_type_mentions_self(a, trait_id))
        }
        slime_hir::HirTypeKind::Tuple(ts) => ts.iter().any(|t| hir_type_mentions_self(t, trait_id)),
        slime_hir::HirTypeKind::Array { elem, .. } | slime_hir::HirTypeKind::Slice(elem) => {
            hir_type_mentions_self(elem, trait_id)
        }
        slime_hir::HirTypeKind::Fn { params, ret, .. } => {
            params.iter().any(|(_, t)| hir_type_mentions_self(t, trait_id))
                || hir_type_mentions_self(ret, trait_id)
        }
        slime_hir::HirTypeKind::Infer | slime_hir::HirTypeKind::Error => false,
    }
}

/// Checks whether coercing `concrete_ty` to `dyn Trait` / `Box<dyn Trait>` violates
/// a `Send` or `Sync` supertrait bound on `trait_id` (`E0425`).
pub(super) fn check_trait_object_transfer(
    hir: &HirModule,
    concrete_ty: &Ty,
    trait_id: DefId,
    active_bounds: &crate::checker::traits::coherence::ActiveBounds,
    span: slime_diagnostics::Span,
) -> Option<slime_diagnostics::Diagnostic> {
    let req = crate::checker::traits::coherence::trait_transfer_requirement(hir, trait_id)?;
    let mut visited = HashSet::new();
    let mut missing = false;
    let why = crate::checker::t12::transfer_error(hir, concrete_ty, req, &mut visited, &mut |idx, r| {
        if !crate::checker::traits::coherence::active_bounds_satisfy_transfer(hir, active_bounds, idx, r) {
            missing = true;
        }
    });
    let reason = why.or_else(|| {
        missing.then(|| "unbounded generic type parameter inside trait object".to_owned())
    })?;
    let tname = hir.traits.get(&trait_id).map_or("?", |t| t.name.as_str());
    let req_label = if req == crate::checker::t12::Boundary::Transfer { "Send" } else { "Sync" };
    Some(
        slime_diagnostics::Diagnostic::error(format!(
            "cannot coerce `{}` into `{tname}` trait object: value is not `{req_label}` ({reason})",
            concrete_ty.display(hir)
        ))
        .with_code("E0425")
        .with_primary(span, format!("nontransferable value behind `{req_label}` trait object")),
    )
}

/// Returns `true` if `ty` implements trait `trait_id` (including generic, conditional, blanket,
/// and bounded type-parameter impls).
pub(super) fn implements_trait_in_scope(
    hir: &HirModule,
    ty: &Ty,
    trait_id: DefId,
    active_bounds: &crate::checker::traits::coherence::ActiveBounds,
) -> bool {
    if let Ty::TypeParam(..) = ty {
        let tname = hir.traits.get(&trait_id).map_or("", |t| t.name.as_str());
        return crate::checker::traits::coherence::type_satisfies_bound(
            hir,
            ty,
            Some(trait_id),
            tname,
            active_bounds,
        );
    }
    crate::checker::traits::coherence::find_matching_impl(hir, ty, trait_id, &[], active_bounds)
        .is_some()
}

/// Finds an operator trait impl (`Add`, `Sub`, `Mul`, `Div`, `Neg`, `Index`) for `ty`.
pub(super) fn find_op_trait_method(
    hir: &HirModule,
    ty: &Ty,
    trait_name: &str,
    method_name: &str,
) -> Option<(DefId, DefId)> {
    let Ty::Named(did, _) = ty else { return None };
    let trait_id = hir
        .traits
        .values()
        .find(|t| t.name == trait_name)
        .map(|t| t.def_id)?;
    let cand = hir
        .all_trait_impl_methods
        .get(&(*did, method_name.to_owned()))?
        .iter()
        .find(|c| c.trait_id == trait_id)?;
    Some((trait_id, cand.fn_id))
}

/// Outcome of resolving a canonical one-hop `From` conversion for `?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FromResolution {
    Unique {
        trait_id: DefId,
        fn_id: DefId,
        impl_args: Vec<Ty>,
    },
    Ambiguous(Vec<(DefId, DefId, slime_diagnostics::Span)>),
    None,
}

/// Returns the leaf declaration name of a possibly `slime-pkg`-mangled symbol.
pub(crate) fn package_leaf_name(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix("__pkg_") {
        if let Some((_, leaf)) = rest.rsplit_once("__") {
            return leaf;
        }
    }
    if let Some(rest) = name.strip_prefix("__module_") {
        if let Some((pkg_len_s, after_pkg_len)) = rest.split_once('_') {
            if let Ok(pkg_len) = pkg_len_s.parse::<usize>() {
                if let Some(mut tail) = after_pkg_len
                    .get(pkg_len..)
                    .and_then(|s| s.strip_prefix('_'))
                {
                    while let Some((seg_len_s, after_len)) = tail.split_once('_') {
                        let Ok(seg_len) = seg_len_s.parse::<usize>() else {
                            break;
                        };
                        let Some(seg) = after_len.get(..seg_len) else {
                            break;
                        };
                        if seg_len == after_len.len() {
                            return seg;
                        }
                        let Some(next) = after_len.get(seg_len..).and_then(|s| s.strip_prefix('_'))
                        else {
                            break;
                        };
                        tail = next;
                    }
                }
            }
        }
    }
    name
}

fn is_from_trait(hir: &HirModule, tr: &slime_hir::HirTrait) -> bool {
    package_leaf_name(&tr.name) == "From"
        && tr.methods.iter().any(|mid| {
            hir.fns
                .get(mid)
                .is_some_and(|m| m.name == "from" && m.params.len() == 1)
        })
}

/// Resolves a canonical, coherent, one-hop `From` conversion `src_ty -> dst_ty`.
///
/// Inspects every `From` trait (including `slime-pkg`-mangled cross-package traits)
/// in deterministic `DefId` order, instantiates generic `impl` parameters, checks
/// non-transitive generic bounds, and reports ambiguity instead of picking arbitrarily.
pub(super) fn resolve_from_impl(
    hir: &HirModule,
    dst_ty: &Ty,
    src_ty: &Ty,
    active_bounds: &crate::checker::traits::coherence::ActiveBounds,
) -> FromResolution {
    if matches!(dst_ty, Ty::Error | Ty::Never | Ty::Infer(_))
        || matches!(src_ty, Ty::Error | Ty::Never | Ty::Infer(_))
    {
        return FromResolution::None;
    }
    let mut from_traits: Vec<DefId> = hir
        .traits
        .values()
        .filter(|tr| is_from_trait(hir, tr))
        .map(|tr| tr.def_id)
        .collect();
    from_traits.sort_by_key(|id| id.0);
    if from_traits.is_empty() {
        return FromResolution::None;
    }

    let mut matches: Vec<(DefId, DefId, Vec<Ty>, slime_diagnostics::Span)> = Vec::new();
    for imp in &hir.impls {
        let Some(tid) = imp.trait_id else { continue };
        if !from_traits.contains(&tid) {
            continue;
        }
        let Some(from_fn_id) = imp
            .methods
            .iter()
            .copied()
            .find(|mid| hir.fns.get(mid).is_some_and(|f| f.name == "from"))
        else {
            continue;
        };
        let Some(from_fn) = hir.fns.get(&from_fn_id) else { continue };
        let Some(p0) = from_fn.params.first() else { continue };
        let Some(pty) = p0.ty.as_ref() else { continue };

        let mut tctx = crate::ty::TypeCtx::new();
        let mut fresh_args = Vec::with_capacity(imp.generics.len());
        for gp in &imp.generics {
            let kind = if gp.is_const {
                InferKind::Const
            } else {
                InferKind::General
            };
            fresh_args.push(tctx.fresh(kind));
        }

        let target = subst_ty(&resolve_hir_type(hir, &imp.target), &fresh_args);
        if matches!(target, Ty::Error) || !tctx.unify(&target, dst_ty) {
            continue;
        }
        if let Some(arg0) = imp.trait_args.first() {
            let trait_src = subst_ty(&resolve_hir_type(hir, arg0), &fresh_args);
            if matches!(trait_src, Ty::Error) || !tctx.unify(&trait_src, src_ty) {
                continue;
            }
        }
        let param_ty = subst_ty(&resolve_hir_type(hir, pty), &fresh_args);
        if matches!(param_ty, Ty::Error) || !tctx.unify(&param_ty, src_ty) {
            continue;
        }
        let resolved_ret = match from_fn.ret.as_ref() {
            Some(ret_ty) => subst_ty(&resolve_hir_type(hir, ret_ty), &fresh_args),
            None => Ty::Unit,
        };
        if matches!(resolved_ret, Ty::Error) || !tctx.unify(&resolved_ret, dst_ty) {
            continue;
        }
        let concrete_args: Vec<Ty> = fresh_args.iter().map(|a| tctx.zonk(a, true)).collect();
        if concrete_args
            .iter()
            .any(|a| matches!(a, Ty::Error | Ty::Infer(_)))
        {
            continue;
        }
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
                    .or_else(|| {
                        hir.symbols
                            .get(bname)
                            .copied()
                            .filter(|id| hir.traits.contains_key(id))
                    });
                if !crate::checker::traits::coherence::type_satisfies_bound(
                    hir,
                    arg_ty,
                    bid,
                    bname,
                    active_bounds,
                ) {
                    bounds_ok = false;
                    break;
                }
            }
            if !bounds_ok {
                break;
            }
        }
        if bounds_ok && !matches.iter().any(|(t, f, _, _)| *t == tid && *f == from_fn_id) {
            matches.push((tid, from_fn_id, concrete_args, imp.span));
        }
    }

    match matches.len() {
        0 => FromResolution::None,
        1 => {
            let (trait_id, fn_id, impl_args, _) = matches.remove(0);
            FromResolution::Unique {
                trait_id,
                fn_id,
                impl_args,
            }
        }
        _ => FromResolution::Ambiguous(
            matches
                .into_iter()
                .map(|(tid, fid, _, sp)| (tid, fid, sp))
                .collect(),
        ),
    }
}

impl Checker<'_> {
    /// Checks a method call on `Ty::DynTrait` or `Ty::BoxDyn` against the trait's method table.
    pub(super) fn check_dyn_trait_method(
        &mut self,
        base: &slime_hir::HirExpr,
        trait_id: DefId,
        is_box: bool,
        method: &str,
        args: &[slime_hir::HirCallArg],
        call_span: slime_diagnostics::Span,
    ) -> Ty {
        let Some(tr) = self.hir.traits.get(&trait_id).cloned() else {
            return Ty::Error;
        };
        for mid in &tr.methods {
            let Some(mfn) = self.hir.fns.get(mid).cloned() else { continue };
            if mfn.name != method {
                continue;
            }
            if mfn
                .params
                .first()
                .is_some_and(|p| p.name == "self" && p.mode == ParamMode::Mut)
            {
                let mutable_recv = self
                    .place_root_local(base)
                    .and_then(|id| self.hir.local(id))
                    .is_some_and(|l| l.is_mut);
                if !mutable_recv {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error(format!(
                            "cannot call `mut self` trait method `{}.{method}` on immutable `{}`",
                            tr.name,
                            if is_box { "Box<dyn ...>" } else { "dyn ..." }
                        ))
                        .with_code("E0405")
                        .with_primary(base.span, "mutable receiver required"),
                    );
                }
            }
            let non_self: Vec<_> = mfn
                .params
                .iter()
                .filter(|p| p.name != "self")
                .collect();
            if args.len() != non_self.len() {
                self.diagnostics.push(
                    slime_diagnostics::Diagnostic::error(format!(
                        "`{}.{method}` expects {} argument(s), got {}",
                        tr.name,
                        non_self.len(),
                        args.len()
                    ))
                    .with_code("E0309")
                    .with_primary(call_span, "argument count mismatch"),
                );
            }
            for (a, p) in args.iter().zip(non_self.iter()) {
                let expected = p
                    .ty
                    .as_ref()
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or(Ty::Error);
                let got = self.check_expr(&a.value, Some(&expected));
                if !self.can_coerce_t10(&got, &expected) && !self.tctx.unify_coerce(&got, &expected) {
                    self.type_mismatch(a.span, &expected, &got);
                }
            }
            return mfn
                .ret
                .as_ref()
                .map(|t| self.lower_hir_type(t))
                .unwrap_or(Ty::Unit);
        }
        self.diagnostics.push(
            slime_diagnostics::Diagnostic::error(format!(
                "no method named `{method}` found on trait `{}`",
                tr.name
            ))
            .with_code("E0310")
            .with_primary(call_span, "unknown trait method"),
        );
        Ty::Error
    }

    /// Returns `true` if `actual` implicitly coerces to `expected` via `T10` (`dyn Trait` / `Box<dyn Trait>` / `Fn*`).
    pub(super) fn can_coerce_t10(&mut self, actual: &Ty, expected: &Ty) -> bool {
        let (a, e) = (self.tctx.resolve(actual), self.tctx.resolve(expected));
        match (&a, &e) {
            (Ty::Named(_, _) | Ty::TypeParam(..), Ty::DynTrait(tid)) => {
                if implements_trait_in_scope(self.hir, &a, *tid, &self.active_type_param_bounds)
                    && check_object_safety(self.hir, *tid, slime_diagnostics::Span::DUMMY).is_none()
                {
                    if let Some(diag) = check_trait_object_transfer(
                        self.hir,
                        &a,
                        *tid,
                        &self.active_type_param_bounds,
                        slime_diagnostics::Span::DUMMY,
                    ) {
                        self.diagnostics.push(diag);
                    }
                    true
                } else {
                    false
                }
            }
            (Ty::BoxDyn(aid), Ty::DynTrait(tid)) => aid == tid,
            (Ty::BoxDyn(aid), Ty::BoxDyn(tid)) => aid == tid,
            (Ty::DynTrait(aid), Ty::DynTrait(tid)) => aid == tid,
            (
                Ty::Fn { params: pa, ret: ra, needs: na },
                Ty::Closure { params: pb, ret: rb, needs: nb, .. },
            ) if pa.len() == pb.len() && na.iter().all(|c| nb.contains(c)) => {
                pa.iter()
                    .zip(pb.iter())
                    .all(|((_, ta), (_, tb))| self.tctx.unify_coerce(ta, tb))
                    && self.tctx.unify_coerce(ra, rb)
            }
            (
                Ty::Closure { kind: ka, params: pa, ret: ra, needs: na },
                Ty::Closure { kind: kb, params: pb, ret: rb, needs: nb },
            ) if pa.len() == pb.len()
                && na.iter().all(|c| nb.contains(c))
                && matches!(
                    (ka, kb),
                    (ClosureKind::Fn, ClosureKind::Fn | ClosureKind::FnMut | ClosureKind::FnOnce)
                        | (ClosureKind::FnMut, ClosureKind::FnMut | ClosureKind::FnOnce)
                        | (ClosureKind::FnOnce, ClosureKind::FnOnce)
                ) =>
            {
                pa.iter()
                    .zip(pb.iter())
                    .all(|((_, ta), (_, tb))| self.tctx.unify_coerce(ta, tb))
                    && self.tctx.unify_coerce(ra, rb)
            }
            _ => false,
        }
    }

    /// Rejects non-inline closure arguments on fused iterator adapters (`E0313`).
    fn require_inline_iter_closure(&mut self, expr: &slime_hir::HirExpr, method: &str) {
        if !matches!(expr.kind, slime_hir::HirExprKind::Closure { .. }) {
            self.diagnostics.push(
                slime_diagnostics::Diagnostic::error(format!(
                    "`{method}` requires an inline closure literal for zero-allocation fusion"
                ))
                .with_code("E0313")
                .with_primary(expr.span, "write the closure inline (`|x| ...`)"),
            );
        }
    }

    /// Checks zero-allocation fused iterator chain methods on `Ty::Iter<T>`.
    pub(super) fn check_iter_method(
        &mut self,
        elem: &Ty,
        method: &str,
        args: &[slime_hir::HirCallArg],
        expected: Option<&Ty>,
        call_span: slime_diagnostics::Span,
    ) -> Option<Ty> {
        match method {
            "filter" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`filter` expects 1 predicate closure")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(elem.clone())));
                }
                self.require_inline_iter_closure(&args[0].value, "filter");
                let pred = Ty::Fn {
                    params: vec![(ParamMode::Read, elem.clone())],
                    ret: Box::new(Ty::Bool),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[0].value, Some(&pred));
                if !self.tctx.unify(&got, &pred) {
                    self.type_mismatch(args[0].span, &pred, &got);
                }
                Some(Ty::Iter(Box::new(elem.clone())))
            }
            "map" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`map` expects 1 transform closure")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(Ty::Error)));
                }
                let out_elem = self.tctx.fresh(InferKind::General);
                self.require_inline_iter_closure(&args[0].value, "map");
                let mapper = Ty::Fn {
                    params: vec![(ParamMode::Read, elem.clone())],
                    ret: Box::new(out_elem.clone()),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[0].value, Some(&mapper));
                if !self.tctx.unify(&got, &mapper) {
                    self.type_mismatch(args[0].span, &mapper, &got);
                }
                Some(Ty::Iter(Box::new(self.tctx.resolve(&out_elem))))
            }
            "fold" => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`fold` expects `(init, |acc, item| ...)`")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 2 arguments"),
                    );
                    return Some(Ty::Error);
                }
                let acc_ty = self.check_expr(&args[0].value, None);
                self.require_inline_iter_closure(&args[1].value, "fold");
                let acc_ty = self.tctx.zonk(&acc_ty, true);
                let step = Ty::Fn {
                    params: vec![(ParamMode::Read, acc_ty.clone()), (ParamMode::Read, elem.clone())],
                    ret: Box::new(acc_ty.clone()),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[1].value, Some(&step));
                if !self.tctx.unify(&got, &step) {
                    self.type_mismatch(args[1].span, &step, &got);
                }
                Some(acc_ty)
            }
            "sum" => Some(elem.clone()),
            "count" => Some(Ty::Int(IntTy::Usize)),
            "any" | "all" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error(format!("`{method}` expects 1 predicate closure"))
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Bool);
                }
                let pred = Ty::Fn {
                    params: vec![(ParamMode::Read, elem.clone())],
                    ret: Box::new(Ty::Bool),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[0].value, Some(&pred));
                if !self.tctx.unify(&got, &pred) {
                    self.type_mismatch(args[0].span, &pred, &got);
                }
                Some(Ty::Bool)
            }
            "enumerate" => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`enumerate` expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 0 arguments"),
                    );
                }
                Some(Ty::Iter(Box::new(Ty::Tuple(vec![
                    Ty::Int(IntTy::Usize),
                    elem.clone(),
                ]))))
            }
            "rev" => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`rev` expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 0 arguments"),
                    );
                }
                Some(Ty::Iter(Box::new(elem.clone())))
            }
            "skip" | "take" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error(format!("`{method}` expects 1 count argument"))
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(elem.clone())));
                }
                let want = Ty::Int(IntTy::Usize);
                let got = self.check_expr(&args[0].value, Some(&want));
                if !self.tctx.unify_coerce(&got, &want) {
                    self.type_mismatch(args[0].span, &want, &got);
                }
                Some(Ty::Iter(Box::new(elem.clone())))
            }
            "zip" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`zip` expects 1 iterator argument")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(Ty::Tuple(vec![elem.clone(), Ty::Error]))));
                }
                let other_ty = self.check_expr(&args[0].value, None);
                let other_elem = match self.tctx.resolve(&other_ty) {
                    Ty::Iter(inner) => *inner,
                    Ty::Error => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            slime_diagnostics::Diagnostic::error(format!(
                                "`zip` expects an iterator, found `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0301")
                            .with_primary(args[0].span, "expected an iterator (`.iter()`)"),
                        );
                        Ty::Error
                    }
                };
                Some(Ty::Iter(Box::new(Ty::Tuple(vec![elem.clone(), other_elem]))))
            }
            "chain" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`chain` expects 1 iterator argument")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(elem.clone())));
                }
                let want = Ty::Iter(Box::new(elem.clone()));
                let got = self.check_expr(&args[0].value, Some(&want));
                if !self.tctx.unify(&got, &want) {
                    self.type_mismatch(args[0].span, &want, &got);
                }
                Some(Ty::Iter(Box::new(elem.clone())))
            }
            "flat_map" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`flat_map` expects 1 transform closure")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Iter(Box::new(Ty::Error)));
                }
                let out_seq = self.tctx.fresh(InferKind::General);
                self.require_inline_iter_closure(&args[0].value, "flat_map");
                let mapper = Ty::Fn {
                    params: vec![(ParamMode::Read, elem.clone())],
                    ret: Box::new(out_seq.clone()),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[0].value, Some(&mapper));
                if !self.tctx.unify(&got, &mapper) {
                    self.type_mismatch(args[0].span, &mapper, &got);
                }
                let seq_resolved = self.tctx.resolve(&out_seq);
                let inner_elem = match seq_resolved {
                    Ty::VecList(e) | Ty::Array(e, _) | Ty::Slice(e) | Ty::Option(e) => *e,
                    Ty::Error => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            slime_diagnostics::Diagnostic::error(format!(
                                "`flat_map` closure must return a sequence (`Vec<T>`, slice, array, or `Option<T>`), found `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0301")
                            .with_primary(args[0].span, "expected a sequence or Option"),
                        );
                        Ty::Error
                    }
                };
                Some(Ty::Iter(Box::new(inner_elem)))
            }
            "find" => {
                if args.len() != 1 {
                    self.diagnostics.push(
                        slime_diagnostics::Diagnostic::error("`find` expects 1 predicate closure")
                            .with_code("E0309")
                            .with_primary(call_span, "expected 1 argument"),
                    );
                    return Some(Ty::Option(Box::new(elem.clone())));
                }
                self.require_inline_iter_closure(&args[0].value, "find");
                let pred = Ty::Fn {
                    params: vec![(ParamMode::Read, elem.clone())],
                    ret: Box::new(Ty::Bool),
                    needs: Vec::new(),
                };
                let got = self.check_expr(&args[0].value, Some(&pred));
                if !self.tctx.unify(&got, &pred) {
                    self.type_mismatch(args[0].span, &pred, &got);
                }
                Some(Ty::Option(Box::new(elem.clone())))
            }
            "collect" => {
                let exp = expected.map(|e| self.tctx.resolve(e));
                match exp {
                    Some(Ty::Map(ek, ev)) => {
                        let want = Ty::Tuple(vec![(*ek).clone(), (*ev).clone()]);
                        if !self.tctx.unify(elem, &want) {
                            self.type_mismatch(call_span, &want, elem);
                        }
                        Some(Ty::Map(ek, ev))
                    }
                    Some(Ty::Set(et)) => {
                        if !self.tctx.unify(elem, &et) {
                            self.type_mismatch(call_span, &et, elem);
                        }
                        Some(Ty::Set(et))
                    }
                    Some(Ty::String) => {
                        let elem_res = self.tctx.resolve(elem);
                        if !matches!(elem_res, Ty::Str | Ty::String | Ty::Char | Ty::Error) {
                            self.diagnostics.push(
                                slime_diagnostics::Diagnostic::error(format!(
                                    "cannot collect `{}` into `String`",
                                    elem_res.display(self.hir)
                                ))
                                .with_code("E0301")
                                .with_primary(call_span, "expected `str`, `String`, or `char` items"),
                            );
                        }
                        Some(Ty::String)
                    }
                    Some(Ty::VecList(et)) => {
                        if !self.tctx.unify(elem, &et) {
                            self.type_mismatch(call_span, &et, elem);
                        }
                        Some(Ty::VecList(et))
                    }
                    _ => Some(Ty::VecList(Box::new(elem.clone()))),
                }
            }
            _ => None,
        }
    }

    /// Emits `E0331` / `E0510` if `ty` uses heap-allocated `T10` types inside `@no_alloc` or `@gpu`.
    pub(super) fn reject_t10_in_restricted_fn(&mut self, ty: &Ty, span: slime_diagnostics::Span) {
        if !self.cur_is_no_alloc && self.current_gpu_stage.is_none() {
            return;
        }
        let resolved = self.tctx.resolve(ty);
        if let Some(what) = t10_heap_feature_name(self.hir, &resolved) {
            let (ctx_name, code) = if self.current_gpu_stage.is_some() {
                ("@gpu", "E0510")
            } else {
                ("@no_alloc", "E0331")
            };
            self.diagnostics.push(
                slime_diagnostics::Diagnostic::error(format!(
                    "`{what}` is not allowed inside `{ctx_name}` functions"
                ))
                .with_code(code)
                .with_primary(span, format!("heap/dynamic dispatch disallowed in `{ctx_name}`"))
                .with_help("use a static generic parameter `fn f<T: Trait>(x: T)` instead"),
            );
        }
    }
}
