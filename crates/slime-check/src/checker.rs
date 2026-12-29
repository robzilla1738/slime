//! Bidirectional type checker, capability/effect verifier, `@copy`/`@world` validator,
//! refinement checker, and static Law of Exclusivity pass for Slime v0.1.

use std::collections::{HashMap, HashSet};

use slime_diagnostics::{Diagnostic, DiagnosticBag, Span};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirCallArg, HirConstArg, HirEnumPatPayload, HirExpr, HirExprKind,
    HirField, HirFn, HirId, HirMatchArm, HirModule, HirPattern, HirPatternKind, HirStmt,
    HirStmtKind, HirType, HirTypeKind, HirVariantKind, LocalId, Resolution,
};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp};

#[path = "builtin_table.rs"]
mod builtin_table;
#[path = "collections.rs"]
mod collections;
#[path = "derive.rs"]
mod derive;
#[path = "gpu_resources.rs"]
mod gpu_resources;
#[path = "layout_cycles.rs"]
mod layout_cycles;
#[path = "loan_flow.rs"]
mod loan_flow;
#[path = "linear.rs"]
mod linear;
#[path = "output.rs"]
mod output;
#[path = "t10.rs"]
mod t10;
#[path = "t11.rs"]
mod t11;
#[path = "t12.rs"]
mod t12;
#[path = "transfer.rs"]
mod transfer;
pub use transfer::TransferFacts;
#[path = "t13_t14_t20_t21.rs"]
mod t13_t14_t20_t21;
pub use t13_t14_t20_t21::validate_embed_path;
#[path = "view_fields.rs"]
mod view_fields;
#[path = "views.rs"]
mod views;

use crate::exhaust::check_match_exhaustiveness;
use crate::ty::{subst_ty, ConstLen, FloatTy, InferKind, IntTy, Ty, TypeCtx, VecElem};

pub use slime_hir::{Edition, PointerWidth};
pub use views::{infer_fn_return_loans, ReturnLoanInfo};

/// Resolves declared types, including alias arguments, before concrete substitution.
pub fn resolve_hir_type(hir: &HirModule, hty: &HirType) -> Ty {
    if let Some(carg) = hir.const_generic_args.get(&hty.id) {
        return match carg {
            HirConstArg::Literal(n) => Ty::ConstVal(*n),
            HirConstArg::Param(idx, name) => Ty::TypeParam(*idx, name.clone()),
        };
    }
    match &hty.kind {
        HirTypeKind::Named { res, args, .. } => {
            let lowered_args: Vec<Ty> = args.iter().map(|a| resolve_hir_type(hir, a)).collect();
            match res {
                Resolution::Def(def_id) => {
                    if let Some(alias) = hir.type_aliases.get(def_id) {
                        if let Some(target) = &alias.target {
                            return subst_ty(&resolve_hir_type(hir, target), &lowered_args);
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

fn self_type_for_def(hir: &HirModule, def_id: DefId) -> Ty {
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

fn subst_trait_self_sig(sig: &FnSigInfo, trait_id: DefId, replacement: &Ty) -> FnSigInfo {
    let mut out = sig.clone();
    for p in &mut out.params {
        p.2 = subst_trait_self_ty(&p.2, trait_id, replacement);
    }
    out.ret = subst_trait_self_ty(&out.ret, trait_id, replacement);
    out
}

fn subst_trait_self_ty(ty: &Ty, trait_id: DefId, replacement: &Ty) -> Ty {
    match ty {
        Ty::Named(id, _) if *id == trait_id => replacement.clone(),
        Ty::Named(id, args) => Ty::Named(
            *id,
            args.iter()
                .map(|a| subst_trait_self_ty(a, trait_id, replacement))
                .collect(),
        ),
        Ty::Option(inner) => Ty::Option(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Result(ok, err) => Ty::Result(
            Box::new(subst_trait_self_ty(ok, trait_id, replacement)),
            Box::new(subst_trait_self_ty(err, trait_id, replacement)),
        ),
        Ty::VecList(inner) => Ty::VecList(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Table(inner) => Ty::Table(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Columns(inner) => Ty::Columns(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: Box::new(subst_trait_self_ty(elem, trait_id, replacement)),
            fields: fields.clone(),
        },
        Ty::Id(inner) => Ty::Id(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Array(inner, len) => Ty::Array(
            Box::new(subst_trait_self_ty(inner, trait_id, replacement)),
            len.clone(),
        ),
        Ty::Slice(inner) => Ty::Slice(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Tuple(elems) => Ty::Tuple(
            elems
                .iter()
                .map(|e| subst_trait_self_ty(e, trait_id, replacement))
                .collect(),
        ),
        Ty::Map(k, v) => Ty::Map(
            Box::new(subst_trait_self_ty(k, trait_id, replacement)),
            Box::new(subst_trait_self_ty(v, trait_id, replacement)),
        ),
        Ty::MapEntry(k, v) => Ty::MapEntry(
            Box::new(subst_trait_self_ty(k, trait_id, replacement)),
            Box::new(subst_trait_self_ty(v, trait_id, replacement)),
        ),
        Ty::Owned(v) => Ty::Owned(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Shared(v) => Ty::Shared(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Box(v) => Ty::Box(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Ptr(v) => Ty::Ptr(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::MutPtr(v) => Ty::MutPtr(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Secret(v) => Ty::Secret(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Chan(v) => Ty::Chan(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Lock(v) => Ty::Lock(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Iter(v) => Ty::Iter(Box::new(subst_trait_self_ty(v, trait_id, replacement))),
        Ty::Closure { kind, params, ret } => Ty::Closure {
            kind: *kind,
            params: params
                .iter()
                .map(|(m, t)| (*m, subst_trait_self_ty(t, trait_id, replacement)))
                .collect(),
            ret: Box::new(subst_trait_self_ty(ret, trait_id, replacement)),
        },
        Ty::Set(inner) => Ty::Set(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params
                .iter()
                .map(|(m, t)| (*m, subst_trait_self_ty(t, trait_id, replacement)))
                .collect(),
            ret: Box::new(subst_trait_self_ty(ret, trait_id, replacement)),
            needs: needs.clone(),
        },
        Ty::TypeRef(inner) => Ty::TypeRef(Box::new(subst_trait_self_ty(inner, trait_id, replacement))),
        other => other.clone(),
    }
}

/// Fast deterministic hasher for dense integer [`HirId`] keys.
#[derive(Default)]
pub struct HirIdHasher(u64);

impl std::hash::Hasher for HirIdHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x517cc1b727220a95);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        let x = u64::from(i).wrapping_mul(0x517cc1b727220a95);
        self.0 = x ^ (x >> 32);
    }
}

/// Hash map keyed by dense [`HirId`] values using [`HirIdHasher`].
pub type HirIdMap<V> = HashMap<HirId, V, std::hash::BuildHasherDefault<HirIdHasher>>;

/// A logical dependency, including requests that failed resolution.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EmbedRequest {
    pub(crate) root: Option<std::path::PathBuf>,
    pub(crate) raw: String,
}

impl EmbedRequest {
    /// Retain symlink spelling without watching absolute or escaping paths.
    pub fn logical_path(&self) -> Option<std::path::PathBuf> {
        use std::path::{Component, Path};
        let path = Path::new(&self.raw);
        if self.raw.is_empty() || path.components().any(|part|
            !matches!(part, Component::Normal(_) | Component::CurDir)) {
            return None;
        }
        Some(self.root.as_ref().map_or_else(|| path.to_owned(), |root| root.join(path)))
    }

    /// Validate against the original package boundary on each observation.
    pub fn resolve(&self) -> Result<std::path::PathBuf, String> {
        validate_embed_path(&self.raw, self.root.as_deref())
    }
}

/// Scoped single-call lend from a Slime buffer, slice, or scalar place to an `extern "c"` pointer parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternLend {
    /// Lend a `Vec<T>`, `[T]`, `Array<T, N>`, `String`, or `str` as a pointer for one C call.
    Slice {
        /// True when lending into `MutPtr<T>` (requires `mut` at call site and writeback).
        mutable: bool,
        /// Element type passed to C.
        elem: Ty,
        /// Packed element width (`Some(8)` / `Some(16)`) for narrow byte/halfword buffers.
        narrow_bits: Option<u32>,
        /// True when `elem` is signed (`i8`/`i16`) so writeback sign-extends.
        signed: bool,
    },
    /// Lend a scalar place (`T` / `mut T`) as a pointer for one C call.
    ScalarRef {
        /// True when lending into `MutPtr<T>` (requires `mut` at call site and writeback).
        mutable: bool,
        /// Scalar pointee type.
        elem: Ty,
        /// Packed scalar width (`Some(8)` / `Some(16)`) for narrow integers stored in 32-bit slots.
        narrow_bits: Option<u32>,
        /// True when `elem` is signed (`i8`/`i16`) so writeback sign-extends.
        signed: bool,
    },
}

/// Output of checking an [`HirModule`].
#[derive(Clone, Debug)]
pub struct CheckResult {
    /// Literal embed requests seen by this check, including unresolved paths.
    /// Do not open a request without validating it against its declaring root.
    pub embed_requests: HashSet<EmbedRequest>,
    /// Width used for pointer-sized literals and subsequent lowering.
    pub pointer_width: PointerWidth,
    /// Resolved, zonked type assigned to each HIR node ID.
    pub expr_types: HirIdMap<Ty>,
    /// Functions depending transitively on a shader handle, derivative or discard.
    pub shader_only: HashSet<DefId>,
    /// Resolved arguments for generic calls and function values, keyed by the call or path expression.
    pub call_type_args: HirIdMap<Vec<Ty>>,
    /// Declared and transitive capability requirements inferred across the current module.
    pub inferred_caps: HashMap<DefId, std::collections::BTreeSet<String>>,
    /// Per-definition facts for incremental generic transfer checking.
    pub transfers: TransferFacts,
    /// Resolved trait `DefId` for trait-bounded type-parameter method calls, keyed by call expression.
    pub call_trait_ids: HirIdMap<DefId>,
    /// Diagnostics produced by type, capability, exclusivity, `@copy`/`@world`, and refinement checks.
    pub diagnostics: DiagnosticBag,
    /// Computed GPU dispatch barrier plans and dirty-column masks.
    pub gpu_dispatches: Vec<crate::gpu_exclusivity::GpuDispatchSchedule>,
    /// String literals visibly coerced into owned `String` values at typed sites.
    pub coerced_string_literals: Option<Box<HashSet<HirId>>>,
    /// Array literals coerced into owned `Vec<T>` values at typed sites.
    pub coerced_vec_literals: Option<Box<HashSet<HirId>>>,
    /// `From::from` impl `DefId` resolved for automatic error conversion on `?`, keyed by `Try` expr ID.
    pub try_from_impls: Option<Box<HashMap<HirId, DefId>>>,
    /// Scoped single-call buffer/slice/scalar lends at trusted `extern "c"` call sites.
    pub extern_lends: Option<Box<HashMap<(HirId, usize), ExternLend>>>,
}

impl CheckResult {
    /// Returns `true` if `id` is a string literal visibly coerced into an owned `String`.
    pub fn is_coerced_string_literal(&self, id: HirId) -> bool {
        self.coerced_string_literals
            .as_deref()
            .is_some_and(|set| set.contains(&id))
    }

    /// Returns `true` if `id` is an array literal coerced into an owned `Vec<T>`.
    pub fn is_coerced_vec_literal(&self, id: HirId) -> bool {
        self.coerced_vec_literals
            .as_deref()
            .is_some_and(|set| set.contains(&id))
    }
}

/// Runs all static semantic checks using the edition of each source file.
pub fn check_module(hir: &HirModule) -> CheckResult {
    check_module_for_target(hir, PointerWidth::W64)
}

/// Runs all static semantic checks on a lowered [`HirModule`] under the given [`Edition`].
pub fn check_module_with_edition(hir: &HirModule, edition: Edition) -> CheckResult {
    check_module_for_target_with_edition(hir, PointerWidth::W64, edition)
}

/// Checks a module for the selected target using its declared editions.
pub fn check_module_for_target(hir: &HirModule, pointer_width: PointerWidth) -> CheckResult {
    check_module_for_target_with_edition(hir, pointer_width, hir.edition)
}

/// Checks a module for the selected target and [`Edition`], including pointer-sized literal bounds.
pub fn check_module_for_target_with_edition(
    hir: &HirModule,
    pointer_width: PointerWidth,
    edition: Edition,
) -> CheckResult {
    check_module_with_options(hir, pointer_width, edition, None, false)
}

/// Checks a module with explicit target width, [`Edition`], `embed` package root, and `trusted` flag.
pub fn check_module_with_options(
    hir: &HirModule,
    pointer_width: PointerWidth,
    edition: Edition,
    embed_root: Option<std::path::PathBuf>,
    is_trusted: bool,
) -> CheckResult {
    check_module_tracking_calls(hir, pointer_width, edition, embed_root, is_trusted, None)
}

/// The same diagnostic is used when replaying unchanged argument bindings.
pub fn missing_argument(fn_name: &str, pname: &str, call_span: Span) -> Diagnostic {
    Diagnostic::error(format!("missing required argument `{pname}` in call to `{fn_name}`"))
        .with_code("E0309")
        .with_primary(call_span, format!("missing `{pname}`"))
}

/// Resolved calls in checking order. An address-taken function cannot use
/// direct calls alone to account for all consumers of a signature change.
#[derive(Default)]
pub struct DirectCalls {
    sites: HashMap<DefId, DirectSites>,
    escaped: HashSet<DefId>,
}

/// Sites in checking order, with source names kept separately from link names.
#[derive(Default)]
pub struct DirectSites {
    /// Spans can move after a body edit without changing the binding.
    pub spans: Vec<Span>,
    // A run of calls to the same import only needs one spelling.
    names: Vec<(usize, String)>,
}

impl DirectSites {
    fn push(&mut self, span: Span, spelling: &str, canonical: &str) {
        let last = self.names.last().map_or(canonical, |(_, name)| name.as_str());
        if spelling != last {
            self.names.push((self.spans.len(), spelling.to_owned()));
        }
        self.spans.push(span);
    }

    /// Return the name as written at a particular call, including aliases.
    pub fn spelling<'a>(&'a self, index: usize, canonical: &'a str) -> &'a str {
        let end = self.names.partition_point(|(first, _)| *first <= index);
        self.names[..end].last().map_or(canonical, |(_, name)| name.as_str())
    }
}

impl DirectCalls {
    /// Consume the verified call sites, excluding any first-class uses.
    pub fn into_sites(self) -> impl Iterator<Item = (DefId, Vec<Span>)> {
        self.into_named_sites().map(|(id, sites)| (id, sites.spans))
    }

    /// Retain source spellings when reproducing diagnostics after an edit.
    pub fn into_named_sites(self) -> impl Iterator<Item = (DefId, DirectSites)> {
        self.sites.into_iter().filter(move |(id, _)| !self.escaped.contains(id))
    }
}

/// Check normally, optionally retaining the call index for a resident client.
pub fn check_module_tracking_calls(
    hir: &HirModule,
    pointer_width: PointerWidth,
    edition: Edition,
    embed_root: Option<std::path::PathBuf>,
    is_trusted: bool,
    calls: Option<&mut DirectCalls>,
) -> CheckResult {
    let mut checker = Checker::new(hir, pointer_width);
    if calls.is_some() {
        checker.calls = Some(Box::default());
    }
    checker.edition = edition;
    checker.embed_root = embed_root;
    checker.is_trusted = hir.attrs.is_trusted || is_trusted;
    checker.collect_signatures();
    checker.validate_type_contracts();
    checker.check_all_items(&HashSet::new());
    checker.check_gpu_print_reachability();
    checker.check_entry_point_cap_reachability();
    checker.check_default_cycles();
    if let (Some(out), Some(index)) = (calls, checker.calls.take()) {
        *out = *index;
    }
    checker.finish()
}

/// Rechecks a module using previously verified function and test bodies.
///
/// The caller must prove the supplied IDs still denote the same definitions, their
/// bodies and dependencies are unchanged, and resolution and target layout agree.
/// The old and new ranges are taken from the respective lowered modules. Restore
/// zonked values only after solving this revision's fresh inference variables.
pub fn check_module_incremental(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
) -> CheckResult {
    check_module_incremental_inner(hir, previous, reusable, None)
        .expect("stable definition IDs need no rekeying")
}

/// Recheck changed bodies after declaration-order IDs changed. Every named
/// type in retained results must map to a current definition; callers must
/// perform a full check if any old nominal identity has no unique successor.
pub fn try_check_module_incremental_rekeyed(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: &HashMap<DefId, DefId>,
) -> Option<CheckResult> {
    check_module_incremental_inner(hir, previous, reusable, Some(def_remap))
}

/// Outcome of [`try_check_module_incremental_owned`], preserving `previous`
/// untouched when errors occur or nominal remapping falls back.
pub enum OwnedCheckOutcome {
    /// Error-free check with untouched tables moved directly out of `previous`.
    Clean(CheckResult),
    /// Check emitted diagnostics; `previous` is returned unmodified for recovery.
    WithErrors {
        /// Complete check result for the current revision.
        current: CheckResult,
        /// Unmodified clean check result from the prior revision.
        previous: Box<CheckResult>,
    },
    /// Nominal remapping failed; run a full check while keeping `previous`.
    Fallback(CheckResult),
}

/// Cached per-function signatures for fast `same_bindings` incremental checking
/// on pure function/test modules.
pub struct CheckSigCache {
    fn_sigs: HashMap<DefId, FnSigInfo>,
    has_defaults: bool,
    has_linear: bool,
    pointer_width: PointerWidth,
}

/// Builds a [`CheckSigCache`] from a clean module for subsequent incremental edits.
pub fn build_sig_cache(hir: &HirModule, pointer_width: PointerWidth) -> CheckSigCache {
    let mut checker = Checker::new(hir, pointer_width);
    let has_defaults = checker.collect_signatures();
    let has_linear = checker.module_has_linear;
    CheckSigCache {
        fn_sigs: checker.fn_sigs,
        has_defaults,
        has_linear,
        pointer_width,
    }
}

/// Fast owned check for `same_bindings` pure fn/test modules: reuses cached
/// `FnSigInfo`s, checks only `rechecked_ids`, and removes `old_rechecked_ranges`
/// directly from `previous.expr_types` when `hir_delta == 0`.
#[allow(clippy::too_many_arguments)]
pub fn check_module_same_bindings_owned(
    hir: &HirModule,
    mut previous: CheckResult,
    sig_cache: &mut CheckSigCache,
    changed_defs: &[DefId],
    rechecked_ids: &[DefId],
    changed_sigs: bool,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    old_rechecked_ranges: &[(u32, u32)],
    hir_delta: i64,
) -> OwnedCheckOutcome {
    if sig_cache.pointer_width != previous.pointer_width
        || sig_cache.fn_sigs.len() != hir.fns.len()
        || sig_cache.has_linear
        || !hir.consts.is_empty()
        || !hir.traits.is_empty()
        || !hir.impls.is_empty()
        || !hir.trait_impls_by_pair.is_empty()
        || !hir.duplicate_inherent_methods.is_empty()
    {
        return OwnedCheckOutcome::Fallback(previous);
    }

    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.fn_sigs = std::mem::take(&mut sig_cache.fn_sigs);
    let mut new_default = false;
    if changed_sigs {
        for &def_id in changed_defs {
            if let Some(f) = hir.fns.get(&def_id) {
                if checker.collect_fn_signature(def_id, f) {
                    new_default = true;
                }
            }
        }
    }
    for &def_id in rechecked_ids {
        if let (Some(f), Some(sig)) = (hir.fns.get(&def_id), checker.fn_sigs.get(&def_id)) {
            for (p, (_, _, ty, _, _)) in f.params.iter().zip(&sig.params) {
                checker.local_types.insert(p.local, ty.clone());
            }
        }
    }

    checker.shader_only = gpu_resources::validate(checker.hir, &mut checker.diagnostics);
    // Match `check_all_items`: check functions in ascending `DefId` order, then
    // tests in module order, regardless of caller-supplied `rechecked_ids` order.
    let sorted_rechecked;
    let ordered_rechecked: &[DefId] = if rechecked_ids.windows(2).all(|w| w[0] <= w[1]) {
        rechecked_ids
    } else {
        let mut ids = rechecked_ids.to_vec();
        ids.sort_unstable();
        sorted_rechecked = ids;
        &sorted_rechecked
    };
    let mut rechecked_tests = Vec::new();
    for &def_id in ordered_rechecked {
        if let Some(f) = hir.fns.get(&def_id) {
            checker.check_fn(f);
        } else if let Some(idx) = hir.tests.iter().position(|t| t.def_id == def_id) {
            rechecked_tests.push(idx);
        }
    }
    if rechecked_tests.len() > 1 {
        rechecked_tests.sort_unstable();
    }
    for idx in rechecked_tests {
        checker.check_test_item(&hir.tests[idx]);
    }
    if sig_cache.has_defaults || new_default {
        checker.check_default_cycles();
    }
    checker.reuse_transfers(&previous, |id| ordered_rechecked.binary_search(&id).is_err(), None)
        .expect("stable definition identities");
    let fn_sigs = std::mem::take(&mut checker.fn_sigs);
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(&previous));
    if result.diagnostics.has_errors() {
        let ranges = merge_reusable_ranges(reusable);
        if !changed_sigs {
            sig_cache.fn_sigs = fn_sigs;
        }
        result.expr_types.reserve(previous.expr_types.len());
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = map_merged_range(&ranges, id) {
                result.expr_types.insert(dst, ty.clone());
            }
        }
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = map_merged_range(&ranges, id) {
                result.call_type_args.insert(dst, args.clone());
            }
        }
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = map_merged_range(&ranges, id) {
                result.call_trait_ids.insert(dst, tid);
            }
        }
        return OwnedCheckOutcome::WithErrors {
            current: result,
            previous: Box::new(previous),
        };
    }
    sig_cache.fn_sigs = fn_sigs;
    if new_default {
        sig_cache.has_defaults = true;
    }

    let direct_count: u32 = old_rechecked_ranges
        .iter()
        .map(|&(s, e)| e.saturating_sub(s))
        .sum();
    if !old_rechecked_ranges.is_empty() && hir_delta == 0 && direct_count <= 512 {
        for &(s, e) in old_rechecked_ranges {
            for id in s..e {
                let hid = HirId(id);
                previous.expr_types.remove(&hid);
                previous.call_type_args.remove(&hid);
                previous.call_trait_ids.remove(&hid);
            }
        }
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        if !changed_sigs && !previous.diagnostics.is_empty() {
            // Preserve untouched diagnostics (e.g. unresolved cross-package imports
            // in unedited functions) when the caller confirmed no prior diagnostic
            // overlaps the rechecked edit span.
            result.diagnostics = previous.diagnostics;
        }
        return OwnedCheckOutcome::Clean(result);
    }

    let ranges = merge_reusable_ranges(reusable);
    let all_identity = reusable.iter().all(|(_, old, new)| old == new);
    if all_identity {
        let in_reusable = |id: HirId| map_merged_range(&ranges, id).is_some();
        previous.expr_types.retain(|id, _| in_reusable(*id));
        previous.call_type_args.retain(|id, _| in_reusable(*id));
        previous.call_trait_ids.retain(|id, _| in_reusable(*id));
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        return OwnedCheckOutcome::Clean(result);
    }
    result.expr_types.reserve(previous.expr_types.len());
    for (id, ty) in previous.expr_types {
        if let Some(dst) = map_merged_range(&ranges, id) {
            result.expr_types.insert(dst, ty);
        }
    }
    for (id, args) in previous.call_type_args {
        if let Some(dst) = map_merged_range(&ranges, id) {
            result.call_type_args.insert(dst, args);
        }
    }
    for (id, tid) in previous.call_trait_ids {
        if let Some(dst) = map_merged_range(&ranges, id) {
            result.call_trait_ids.insert(dst, tid);
        }
    }
    OwnedCheckOutcome::Clean(result)
}

/// Owned variant of incremental checking that moves untouched `expr_types` and
/// `call_type_args` entries out of `previous` without cloning unchanged types
/// on error-free revisions.
pub fn try_check_module_incremental_owned(
    hir: &HirModule,
    mut previous: CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> OwnedCheckOutcome {
    let reused_set: HashSet<DefId> = reusable.iter().map(|entry| entry.0).collect();
    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.collect_signatures();
    checker.validate_type_contracts();
    if checker.reuse_transfers(&previous, |id| reused_set.contains(&id), def_remap).is_none() {
        return OwnedCheckOutcome::Fallback(previous);
    }
    checker.check_all_items(&reused_set);
    checker.check_default_cycles();
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(&previous));

    let all_identity = def_remap.is_none()
        && reusable.iter().all(|(_, old, new)| old == new);
    let ranges = merge_reusable_ranges(reusable);
    if all_identity && !result.diagnostics.has_errors() {
        let in_reusable = |id: HirId| map_merged_range(&ranges, id).is_some();
        previous.expr_types.retain(|id, _| in_reusable(*id));
        previous.call_type_args.retain(|id, _| in_reusable(*id));
        previous.call_trait_ids.retain(|id, _| in_reusable(*id));
        previous.expr_types.extend(result.expr_types);
        previous.call_type_args.extend(result.call_type_args);
        previous.call_trait_ids.extend(result.call_trait_ids);
        result.expr_types = previous.expr_types;
        result.call_type_args = previous.call_type_args;
        result.call_trait_ids = previous.call_trait_ids;
        return OwnedCheckOutcome::Clean(result);
    }

    let destination = |id: HirId| map_merged_range(&ranges, id);
    result.expr_types.reserve(previous.expr_types.len());

    if result.diagnostics.has_errors() {
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = destination(id) {
                let ty = match def_remap {
                    Some(remap) => match remap_nominal_ty(ty, remap) {
                        Some(t) => t,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => ty.clone(),
                };
                result.expr_types.insert(dst, ty);
            }
        }
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = destination(id) {
                let args = match def_remap {
                    Some(remap) => match args
                        .iter()
                        .map(|ty| remap_nominal_ty(ty, remap))
                        .collect::<Option<Vec<_>>>()
                    {
                        Some(v) => v,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => args.clone(),
                };
                result.call_type_args.insert(dst, args);
            }
        }
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = destination(id) {
                let tid = match def_remap {
                    Some(remap) => match remap.get(&tid).copied() {
                        Some(t) => t,
                        None => return OwnedCheckOutcome::Fallback(previous),
                    },
                    None => tid,
                };
                result.call_trait_ids.insert(dst, tid);
            }
        }
        return OwnedCheckOutcome::WithErrors {
            current: result,
            previous: Box::new(previous),
        };
    }

    if let Some(remap) = def_remap {
        // Validate remapping before consuming `previous` so fallback never drops it.
        let mut mapped_exprs = Vec::with_capacity(previous.expr_types.len());
        for (&id, ty) in &previous.expr_types {
            if let Some(dst) = destination(id) {
                let Some(mapped) = remap_nominal_ty(ty, remap) else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_exprs.push((dst, mapped));
            }
        }
        let mut mapped_calls = Vec::with_capacity(previous.call_type_args.len());
        for (&id, args) in &previous.call_type_args {
            if let Some(dst) = destination(id) {
                let Some(mapped) = args
                    .iter()
                    .map(|ty| remap_nominal_ty(ty, remap))
                    .collect::<Option<Vec<_>>>()
                else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_calls.push((dst, mapped));
            }
        }
        let mut mapped_traits = Vec::with_capacity(previous.call_trait_ids.len());
        for (&id, &tid) in &previous.call_trait_ids {
            if let Some(dst) = destination(id) {
                let Some(&mapped) = remap.get(&tid) else {
                    return OwnedCheckOutcome::Fallback(previous);
                };
                mapped_traits.push((dst, mapped));
            }
        }
        for (dst, ty) in mapped_exprs {
            result.expr_types.insert(dst, ty);
        }
        for (dst, args) in mapped_calls {
            result.call_type_args.insert(dst, args);
        }
        for (dst, tid) in mapped_traits {
            result.call_trait_ids.insert(dst, tid);
        }
        return OwnedCheckOutcome::Clean(result);
    }

    for (id, ty) in previous.expr_types {
        if let Some(dst) = destination(id) {
            result.expr_types.insert(dst, ty);
        }
    }
    for (id, args) in previous.call_type_args {
        if let Some(dst) = destination(id) {
            result.call_type_args.insert(dst, args);
        }
    }
    for (id, tid) in previous.call_trait_ids {
        if let Some(dst) = destination(id) {
            result.call_trait_ids.insert(dst, tid);
        }
    }
    OwnedCheckOutcome::Clean(result)
}

fn merge_reusable_ranges(
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
) -> Vec<(u32, u32, i64)> {
    let mut ranges: Vec<(u32, u32, i64)> = reusable
        .iter()
        .filter(|(_, old, _)| old.start < old.end)
        .map(|(_, old, new)| {
            assert_eq!(old.len(), new.len());
            (old.start, old.end, i64::from(new.start) - i64::from(old.start))
        })
        .collect();
    if !ranges.windows(2).all(|w| w[0].0 <= w[1].0) {
        ranges.sort_unstable_by_key(|&(start, _, _)| start);
    }
    let mut merged: Vec<(u32, u32, i64)> = Vec::with_capacity(ranges.len().min(4));
    for (start, end, delta) in ranges {
        if let Some(last) = merged.last_mut() {
            if last.1 == start && last.2 == delta {
                last.1 = end;
                continue;
            }
        }
        merged.push((start, end, delta));
    }
    merged
}

#[inline]
fn map_merged_range(ranges: &[(u32, u32, i64)], id: HirId) -> Option<HirId> {
    if ranges.len() == 1 {
        let (start, end, delta) = ranges[0];
        return (id.0 >= start && id.0 < end)
            .then_some(HirId((i64::from(id.0) + delta) as u32));
    }
    if ranges.len() <= 4 {
        for &(start, end, delta) in ranges {
            if id.0 < start {
                return None;
            }
            if id.0 < end {
                return Some(HirId((i64::from(id.0) + delta) as u32));
            }
        }
        return None;
    }
    let pos = ranges.partition_point(|&(start, _, _)| start <= id.0);
    let &(start, end, delta) = ranges.get(pos.checked_sub(1)?)?;
    (id.0 >= start && id.0 < end).then_some(HirId((i64::from(id.0) + delta) as u32))
}

fn check_module_incremental_inner(
    hir: &HirModule,
    previous: &CheckResult,
    reusable: &[(DefId, std::ops::Range<u32>, std::ops::Range<u32>)],
    def_remap: Option<&HashMap<DefId, DefId>>,
) -> Option<CheckResult> {
    let mut checker = Checker::new(hir, previous.pointer_width);
    checker.collect_signatures();
    checker.validate_type_contracts();
    let reused_set = reusable.iter().map(|entry| entry.0).collect::<HashSet<_>>();
    checker.reuse_transfers(previous, |id| reused_set.contains(&id), def_remap)?;
    checker.check_all_items(&reused_set);
    checker.check_default_cycles();
    let run_gpu = checker.saw_gpu_dispatch
        || !previous.gpu_dispatches.is_empty()
        || !previous.diagnostics.is_empty();
    let mut result = checker.finish_with_gpu_check(run_gpu, Some(previous));
    // HIR IDs are dense. Map only the reused ranges, then visit each
    // populated type entry once. Most nodes have no generic call arguments.
    let mut ranges: Vec<(u32, u32, i64)> = reusable
        .iter()
        .filter(|(_, old, _)| old.start < old.end)
        .map(|(_, old, new)| {
            assert_eq!(old.len(), new.len());
            (old.start, old.end, i64::from(new.start) - i64::from(old.start))
        })
        .collect();
    if !ranges.windows(2).all(|w| w[0].0 <= w[1].0) {
        ranges.sort_unstable_by_key(|&(start, _, _)| start);
    }
    let destination = |id: HirId| -> Option<HirId> {
        let pos = ranges.partition_point(|&(start, _, _)| start <= id.0);
        let &(start, end, delta) = ranges.get(pos.checked_sub(1)?)?;
        if id.0 >= start && id.0 < end {
            Some(HirId((i64::from(id.0) + delta) as u32))
        } else {
            None
        }
    };
    result.expr_types.reserve(previous.expr_types.len());
    for (&id, ty) in &previous.expr_types {
        if let Some(dst) = destination(id) {
            let ty = match def_remap {
                Some(remap) => remap_nominal_ty(ty, remap)?,
                None => ty.clone(),
            };
            result.expr_types.insert(dst, ty);
        }
    }
    for (&id, args) in &previous.call_type_args {
        if let Some(dst) = destination(id) {
            let args = match def_remap {
                Some(remap) => args.iter().map(|ty| remap_nominal_ty(ty, remap)).collect::<Option<Vec<_>>>()?,
                None => args.clone(),
            };
            result.call_type_args.insert(dst, args);
        }
    }
    for (&id, &tid) in &previous.call_trait_ids {
        if let Some(dst) = destination(id) {
            let tid = match def_remap {
                Some(remap) => *remap.get(&tid)?,
                None => tid,
            };
            result.call_trait_ids.insert(dst, tid);
        }
    }
    Some(result)
}

// The bare Box.new receiver has no trait identity until its target type is known.
const BOX_CONSTRUCTOR: DefId = DefId(u32::MAX);

fn remap_nominal_ty(ty: &Ty, definitions: &HashMap<DefId, DefId>) -> Option<Ty> {
    let map = |ty: &Ty| remap_nominal_ty(ty, definitions).map(Box::new);
    let many = |items: &[Ty]| items.iter().map(|ty| remap_nominal_ty(ty, definitions)).collect::<Option<Vec<_>>>();
    Some(match ty {
        Ty::Named(id, args) => Ty::Named(*definitions.get(id)?, many(args)?),
        Ty::Option(inner) => Ty::Option(map(inner)?),
        Ty::Result(ok, err) => Ty::Result(map(ok)?, map(err)?),
        Ty::VecList(inner) => Ty::VecList(map(inner)?),
        Ty::Table(inner) => Ty::Table(map(inner)?),
        Ty::Columns(inner) => Ty::Columns(map(inner)?),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: map(elem)?,
            fields: fields.clone(),
        },
        Ty::Id(inner) => Ty::Id(map(inner)?),
        Ty::Map(key, value) => Ty::Map(map(key)?, map(value)?),
        Ty::MapEntry(key, value) => Ty::MapEntry(map(key)?, map(value)?),
        Ty::Owned(inner) => Ty::Owned(map(inner)?),
        Ty::Shared(inner) => Ty::Shared(map(inner)?),
        Ty::Box(inner) => Ty::Box(map(inner)?),
        Ty::Ptr(inner) => Ty::Ptr(map(inner)?),
        Ty::MutPtr(inner) => Ty::MutPtr(map(inner)?),
        Ty::Secret(inner) => Ty::Secret(map(inner)?),
        Ty::Chan(inner) => Ty::Chan(map(inner)?),
        Ty::RecvState(inner) => Ty::RecvState(map(inner)?),
        Ty::SendOwnedResult(inner) => Ty::SendOwnedResult(map(inner)?),
        Ty::RecvWaitResult(inner) => Ty::RecvWaitResult(map(inner)?),
        Ty::SendWaitResult(inner) => Ty::SendWaitResult(map(inner)?),
        Ty::WaitEvent(inner) => Ty::WaitEvent(map(inner)?),
        Ty::Lock(inner) => Ty::Lock(map(inner)?),
        Ty::AtomicU64 => Ty::AtomicU64,
        Ty::AtomicBool => Ty::AtomicBool,
        Ty::Iter(inner) => Ty::Iter(map(inner)?),
        Ty::DynTrait(tid) => Ty::DynTrait(*definitions.get(tid)?),
        Ty::BoxDyn(BOX_CONSTRUCTOR) => Ty::BoxDyn(BOX_CONSTRUCTOR),
        Ty::BoxDyn(tid) => Ty::BoxDyn(*definitions.get(tid)?),
        Ty::Closure { kind, params, ret } => Ty::Closure {
            kind: *kind,
            params: params
                .iter()
                .map(|(mode, ty)| Some((*mode, remap_nominal_ty(ty, definitions)?)))
                .collect::<Option<Vec<_>>>()?,
            ret: map(ret)?,
        },
        Ty::Set(inner) => Ty::Set(map(inner)?),
        Ty::Tape(inner) => Ty::Tape(map(inner)?),
        Ty::Run(world, input) => Ty::Run(map(world)?, map(input)?),
        Ty::Branch(world, input, params) => Ty::Branch(map(world)?, map(input)?, map(params)?),
        Ty::DiffWitness(inner) => Ty::DiffWitness(map(inner)?),
        Ty::Array(_, Some(ConstLen::Infer(_))) => return None,
        Ty::Array(inner, len) => Ty::Array(map(inner)?, len.clone()),
        Ty::Slice(inner) => Ty::Slice(map(inner)?),
        Ty::View(inner) => Ty::View(map(inner)?),
        Ty::MutView(inner) => Ty::MutView(map(inner)?),
        Ty::Tuple(items) => Ty::Tuple(many(items)?),
        Ty::Range(inner) => Ty::Range(map(inner)?),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params.iter().map(|(mode, ty)| Some((*mode, remap_nominal_ty(ty, definitions)?))).collect::<Option<Vec<_>>>()?,
            ret: map(ret)?,
            needs: needs.clone(),
        },
        Ty::TypeRef(inner) => Ty::TypeRef(map(inner)?),
        Ty::Infer(_) | Ty::Error => return None,
        scalar @ (Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::Float(_) | Ty::Char
            | Ty::Str | Ty::String | Ty::GpuResource(_) | Ty::Vec(..) | Ty::Mat(_)
            | Ty::TableStats | Ty::CapacityError | Ty::HistoryError | Ty::TapeError
            | Ty::CheckError | Ty::FmtError | Ty::IoError | Ty::DbError | Ty::FsMeta | Ty::SockAddr | Ty::BuiltinHandle(_) | Ty::ComptimeField | Ty::ComptimeVariant | Ty::ComptimeProj
            | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64
            | Ty::TypeParam(..) | Ty::ConstVal(_) | Ty::Capability(_) | Ty::Never) => scalar.clone(),
    })
}

/// Single projection step in a [`PlacePath`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum PlaceProj {
    Field(String),
    /// Constant literal index (`Some(i)`) or dynamic runtime index (`None`).
    Index(Option<i64>),
    /// Known endpoints in half-open coordinates. Unknown endpoints are conservative.
    Range { start: Option<i64>, end: Option<i64> },
}

impl PlaceProj {
    fn from_index(index: &HirExpr) -> Self {
        let HirExprKind::Range { start, end, inclusive } = &index.kind else {
            return Self::Index(eval_const_i64(index));
        };
        let start = start.as_deref().map_or(Some(0), eval_const_i64);
        let end = end.as_deref().and_then(eval_const_i64)
            .and_then(|n| n.checked_add(i64::from(*inclusive)));
        Self::Range { start, end }
    }

    fn interval(&self) -> (Option<i64>, Option<i64>) {
        match self {
            Self::Range { start, end } => (*start, *end),
            Self::Index(index) => (*index, index.and_then(|i| i.checked_add(1))),
            Self::Field(_) => (None, None),
        }
    }
}

/// Canonical root-and-projection path used for static exclusivity, slice aliasing, and mutable-iteration checks.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlacePath {
    root: LocalId,
    projs: Vec<PlaceProj>,
}

impl PlacePath {
    fn local(root: LocalId) -> Self {
        Self { root, projs: Vec::new() }
    }

    fn roots(paths: &[Self]) -> Vec<LocalId> {
        let mut roots = Vec::new();
        for path in paths {
            if !roots.contains(&path.root) {
                roots.push(path.root);
            }
        }
        roots
    }

    fn overlaps(&self, other: &Self) -> bool {
        if self.root != other.root {
            return false;
        }
        // Two projections conflict unless they diverge on distinct struct fields
        // or provably distinct constant literal indices.
        for (a, b) in self.projs.iter().zip(other.projs.iter()) {
            match (a, b) {
                (PlaceProj::Field(fa), PlaceProj::Field(fb)) if fa != fb => return false,
                (PlaceProj::Index(Some(ia)), PlaceProj::Index(Some(ib))) if ia != ib => return false,
                (PlaceProj::Range { .. }, _) | (_, PlaceProj::Range { .. }) => {
                    let (lo, hi) = a.interval();
                    let (other_lo, other_hi) = b.interval();
                    // Projections after a range are relative to that view.
                    // They cannot establish disjointness in the original coordinates.
                    return !(lo.zip(hi).is_some_and(|(x, y)| x == y)
                        || other_lo.zip(other_hi).is_some_and(|(x, y)| x == y)
                        || hi.zip(other_lo).is_some_and(|(x, y)| x <= y)
                        || other_hi.zip(lo).is_some_and(|(x, y)| x <= y));
                }
                _ => {}
            }
        }
        true
    }

    fn has_dynamic_index(&self) -> bool {
        self.projs.iter().any(|p| matches!(p,
            PlaceProj::Index(None)
            | PlaceProj::Range { start: None, .. }
            | PlaceProj::Range { end: None, .. }
        ))
    }

    fn display(&self, hir: &HirModule) -> String {
        let base = hir
            .local(self.root)
            .map(|l| l.name.as_str())
            .unwrap_or("?");
        let mut out = base.to_owned();
        for p in &self.projs {
            match p {
                PlaceProj::Field(f) => {
                    out.push('.');
                    out.push_str(f);
                }
                PlaceProj::Index(Some(i)) => {
                    out.push('[');
                    out.push_str(&i.to_string());
                    out.push(']');
                }
                PlaceProj::Index(None) => out.push_str("[_]"),
                PlaceProj::Range { start, end } => {
                    let label = |n: &Option<i64>| n.map_or_else(|| "_".to_owned(), |i| i.to_string());
                    out.push_str(&format!("[{}..{}]", label(start), label(end)));
                }
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
struct ActiveMutIter {
    place: PlacePath,
    binder: String,
    for_span: Span,
}

#[derive(Clone, Debug, Default)]
struct BorrowedViewInfo {
    fields: Box<[view_fields::ViewField]>,
    // A conditional borrow can have more than one possible backing allocation.
    sources: Vec<PlacePath>,
    // Backing containers this binding is a direct view/borrow alias of.
    view_aliases: Vec<PlacePath>,
    // A simple inferred str binding can be split into an owner and its view.
    string_init: Option<Span>,
    col_fields: Option<Vec<String>>,
    invalidated_at: Option<(LocalId, Span)>,
}

impl loan_flow::Join for BorrowedViewInfo {
    fn join(&mut self, other: &Self) {
        for (field, incoming) in self.fields.iter_mut().zip(&other.fields) {
            field.join(incoming);
        }
        for source in &other.sources {
            if !self.sources.contains(source) {
                self.sources.push(source.clone());
            }
        }
        for alias in &other.view_aliases {
            if !self.view_aliases.contains(alias) {
                self.view_aliases.push(alias.clone());
            }
        }
        if self.col_fields != other.col_fields {
            self.col_fields = None;
        }
        self.invalidated_at = self.invalidated_at.or(other.invalidated_at);
    }
}

#[derive(Clone)]
struct FnSigInfo {
    params: Vec<(String, ParamMode, Ty, bool /* has_default */, Option<HirExpr>)>,
    ret: Ty,
    return_loans: views::ReturnLoanInfo,
    needs: Vec<String>,
    num_generics: usize,
    impl_generics_count: usize,
    /// Per-type-parameter resolved trait bounds `(trait_def_id, trait_name, param_span)`.
    generic_bounds: Vec<Vec<(Option<DefId>, String, Span)>>,
}

// Defer range checks until inference has resolved unsuffixed literals. The
// magnitude of a signed minimum fits in u64 but not in its positive type.
struct IntegerLiteral {
    id: HirId,
    span: Span,
    magnitude: Option<u64>,
    negated: bool,
}

impl IntegerLiteral {
    fn fits(&self, ty: IntTy, pointer_width: PointerWidth) -> bool {
        let Some(value) = self.magnitude else { return false };
        let bits = ty.bits(pointer_width);
        if ty.is_signed() {
            let limit = 1u64 << (bits - 1);
            value < limit || (self.negated && value == limit)
        } else {
            (!self.negated || value == 0) && (bits == 64 || value < (1u64 << bits))
        }
    }
}

pub(super) type ClosureCaptures = (Vec<(LocalId, Span)>, Vec<(LocalId, Span)>);

struct Checker<'a> {
    calls: Option<Box<DirectCalls>>,
    pointer_width: PointerWidth,
    edition: Edition,
    integers: Vec<IntegerLiteral>,
    hir: &'a HirModule,
    tctx: TypeCtx,
    diagnostics: DiagnosticBag,
    shader_only: HashSet<DefId>,
    expr_types: HirIdMap<Ty>,
    call_type_args: HirIdMap<Vec<Ty>>,
    bounded_function_values: Vec<(HirId, DefId, Span, String)>,
    transfer_owner: Option<(DefId, u32, u32)>,
    transfers: TransferFacts,
    call_trait_ids: HirIdMap<DefId>,
    local_types: HashMap<LocalId, Ty>,
    fn_sigs: HashMap<DefId, FnSigInfo>,
    const_types: HashMap<DefId, Ty>,
    /// Current enclosing function return type (for `return` and `?`).
    cur_ret_ty: Option<Ty>,
    /// Parameter `LocalId`s of the currently checked function (non-local owners).
    current_fn_params: HashSet<LocalId>,
    /// Active type parameter trait bounds in the currently checked function.
    active_type_param_bounds: HashMap<u32, Vec<(Option<DefId>, String, Span)>>,
    active_const_params: HashSet<u32>,
    /// Whether inside a `test` block (`?` allowed for any `Result`/`Option`).
    in_test: bool,
    /// Whether inside `fn main()` or a `test` block (requires active target runtime providers).
    in_entry_point: bool,
    /// Whether binding a pattern inside a `match` arm (rejects unknown capitalized names).
    in_match_arm: bool,
    /// Currently checked function `DefId` (for entry-point capability reachability).
    current_fn_id: Option<DefId>,
    /// Direct callees of the currently checked `test` item.
    current_test_callees: Vec<DefId>,
    /// Direct callee graph recorded during checking.
    fn_direct_callees: HashMap<DefId, Vec<DefId>>,
    /// Unavailable runtime capability calls directly inside each function (including inside `with`).
    fn_direct_unavailable_caps: HashMap<DefId, Vec<(String, Span)>>,
    /// Test item entry points `(name, direct_callees)` checked after `check_all_items`.
    test_roots: Vec<(String, Vec<DefId>)>,
    /// Lexical binding identities for loan lifetime and interpolation checks.
    in_scope_locals: Vec<LocalId>,
    /// Capabilities available in the current scope (`needs` + active `provide`).
    active_caps: HashSet<String>,
    /// Whether inside a `@step` function (forbids presentation/IO capabilities).
    in_step: bool,
    /// Active `@gpu(...)` stage when checking a shader entry point.
    current_gpu_stage: Option<slime_hir::GpuStage>,
    cur_is_no_alloc: bool,
    try_from_impls: HashMap<HirId, DefId>,
    in_tasks_scope: bool,
    in_bounded_tasks_scope: bool,
    tasks_allowed_spawns: HashSet<HirId>,
    task_captures: Vec<t12::TaskCapture>,
    task_body: Option<HirId>,
    cur_fn_has_on_cancel: bool,
    is_trusted: bool,
    embed_root: Option<std::path::PathBuf>,
    embed_requests: HashSet<EmbedRequest>,
    inferred_caps: HashMap<DefId, std::collections::BTreeSet<String>>,
    /// Active mutable loop iterations (Law of Exclusivity §2.4).
    active_mut_iters: Vec<ActiveMutIter>,
    /// Straight-line moved non-Copy locals.
    moved_locals: HashMap<LocalId, Span>,
    /// Borrowed slice/view locals tracked back to their owner for refill/escape checks.
    borrowed_views: HashMap<LocalId, BorrowedViewInfo>,
    view_access: Option<view_fields::Access>,
    conditional_writes: bool,
    view_loops: views::LoopBindings,
    view_branches: loan_flow::Branches<BorrowedViewInfo>,
    /// Locals bound to (or wrapping) closures that capture outer state.
    escaping_closure_locals: HashMap<LocalId, Vec<(LocalId, Span)>>,
    /// Locals bound to closures, storing (all_caps, mut_caps) for exclusivity checks.
    closure_captures: HashMap<LocalId, ClosureCaptures>,
    /// Expressions whose immediate value is borrowed in place (allows non-Copy `Vec[i]`).
    borrowed_place_exprs: HashSet<HirId>,
    /// Index/field expressions rooted at a non-Copy `Vec[i]` (rejected with E0401 if moved/copied out).
    non_copy_index_ids: HashSet<HirId>,
    /// Temporary `str`/slice views derived from a non-Copy `Vec[i]` row.
    temp_row_view_ids: HashSet<HirId>,
    /// Receiver/place expressions mutated during checking (used by closure exclusivity liveness).
    pub(super) mut_access_exprs: HashSet<HirId>,
    /// Ownership transfers, keyed by the consumed place (including branch results).
    move_access_exprs: HashSet<HirId>,
    split_scrutinee: Option<HirId>,
    split_owners: Vec<(LocalId, Span)>,
    shared_slices: HashSet<LocalId>,
    closure_depth: usize,
    /// Whether inside a loop (for `break`/`continue`).
    // None for while/for, Some((result type, saw break)) for value-producing loops.
    loops: Vec<Option<(Ty, bool)>>,
    /// Cached flag: true iff any struct or enum in this module carries `@linear`.
    module_has_linear: bool,
    /// True if any checked expression contains a `.dispatch(...)` method call.
    saw_gpu_dispatch: bool,
    /// String literals visibly coerced to owned `String`.
    coerced_string_literals: HashSet<HirId>,
    /// Array literals coerced to owned `Vec<T>`.
    coerced_vec_literals: HashSet<HirId>,
    /// Active `comptime for` descriptor bindings in lexical scope.
    comptime_env: HashMap<LocalId, Ty>,
    reflected_types: HashMap<LocalId, Ty>,
    extern_lends: HashMap<(HirId, usize), ExternLend>,
}

impl<'a> Checker<'a> {
    fn new(hir: &'a HirModule, pointer_width: PointerWidth) -> Self {
        let module_has_linear = hir.structs.values().any(|s| s.attrs.is_linear)
            || hir.enums.values().any(|e| e.attrs.is_linear);
        Self {
            calls: None,
            pointer_width,
            edition: hir.edition,
            hir,
            tctx: TypeCtx::new(),
            diagnostics: DiagnosticBag::new(),
            shader_only: HashSet::new(),
            expr_types: HirIdMap::default(),
            call_type_args: HirIdMap::default(),
            bounded_function_values: Vec::new(),
            transfer_owner: None,
            transfers: TransferFacts::default(),
            call_trait_ids: HirIdMap::default(),
            integers: Vec::new(),
            local_types: HashMap::new(),
            fn_sigs: HashMap::new(),
            const_types: HashMap::new(),
            cur_ret_ty: None,
            current_fn_params: HashSet::new(),
            active_type_param_bounds: HashMap::new(),
            active_const_params: HashSet::new(),
            in_test: false,
            in_entry_point: false,
            in_match_arm: false,
            current_fn_id: None,
            current_test_callees: Vec::new(),
            fn_direct_callees: HashMap::new(),
            fn_direct_unavailable_caps: HashMap::new(),
            test_roots: Vec::new(),
            in_scope_locals: Vec::new(),
            active_caps: HashSet::new(),
            in_step: false,
            current_gpu_stage: None,
            cur_is_no_alloc: false,
            try_from_impls: HashMap::new(),
            in_tasks_scope: false,
            in_bounded_tasks_scope: false,
            tasks_allowed_spawns: HashSet::new(),
            task_captures: Vec::new(),
            task_body: None,
            cur_fn_has_on_cancel: false,
            is_trusted: hir.attrs.is_trusted,
            embed_root: None,
            embed_requests: HashSet::new(),
            inferred_caps: t11::infer_private_uses(hir),
            active_mut_iters: Vec::new(),
            moved_locals: HashMap::new(),
            borrowed_views: HashMap::new(),
            view_access: None,
            conditional_writes: false,
            view_loops: views::LoopBindings::default(),
            view_branches: loan_flow::Branches::new(),
            escaping_closure_locals: HashMap::new(),
            closure_captures: HashMap::new(),
            borrowed_place_exprs: HashSet::new(),
            non_copy_index_ids: HashSet::new(),
            temp_row_view_ids: HashSet::new(),
            mut_access_exprs: HashSet::new(),
            move_access_exprs: HashSet::new(),
            split_scrutinee: None,
            split_owners: Vec::new(),
            shared_slices: HashSet::new(),
            closure_depth: 0,
            loops: Vec::new(),
            module_has_linear,
            saw_gpu_dispatch: false,
            coerced_string_literals: HashSet::new(),
            coerced_vec_literals: HashSet::new(),
            comptime_env: HashMap::new(),
            reflected_types: HashMap::new(),
            extern_lends: HashMap::new(),
        }
    }

    fn finish(self) -> CheckResult {
        let run_gpu = self.saw_gpu_dispatch;
        self.finish_with_gpu_check(run_gpu, None)
    }

    fn finish_with_gpu_check(mut self, run_gpu: bool, previous: Option<&CheckResult>) -> CheckResult {
        let pointer_width = self.pointer_width;
        for ty in self.expr_types.values_mut() {
            self.tctx.zonk_in_place(ty, true);
        }
        for ty in self.call_type_args.values_mut().flatten() {
            self.tctx.zonk_in_place(ty, true);
        }
        self.transfers.validate(self.hir, &self.call_type_args, previous, &mut self.diagnostics);
        for literal in self.integers {
            let Some(Ty::Int(ty)) = self.expr_types.get(&literal.id) else { continue };
            if !literal.fits(*ty, pointer_width) {
                self.diagnostics.push(
                    Diagnostic::error(format!("integer literal out of range for `{}`", ty.as_str()))
                        .with_code("E0319")
                        .with_primary(literal.span, "value cannot be represented in this type"),
                );
            }
        }
        let gpu_dispatches = if run_gpu {
            crate::gpu_exclusivity::check_gpu_dispatches(
                self.hir,
                &self.local_types,
                &self.tctx,
                &mut self.diagnostics,
            )
        } else {
            Vec::new()
        };
        CheckResult {
            embed_requests: self.embed_requests,
            pointer_width,
            expr_types: self.expr_types,
            call_type_args: self.call_type_args,
            inferred_caps: self.inferred_caps,
            transfers: self.transfers,
            call_trait_ids: self.call_trait_ids,
            diagnostics: self.diagnostics,
            shader_only: self.shader_only,
            gpu_dispatches,
            coerced_string_literals: (!self.coerced_string_literals.is_empty())
                .then(|| Box::new(self.coerced_string_literals)),
            coerced_vec_literals: (!self.coerced_vec_literals.is_empty())
                .then(|| Box::new(self.coerced_vec_literals)),
            try_from_impls: (!self.try_from_impls.is_empty())
                .then(|| Box::new(self.try_from_impls)),
            extern_lends: (!self.extern_lends.is_empty())
                .then(|| Box::new(self.extern_lends)),
        }
    }

    fn lower_hir_type(&self, hty: &HirType) -> Ty {
        resolve_hir_type(self.hir, hty)
    }

    fn resolve_generic_bounds(&self, f: &HirFn) -> Vec<Vec<(Option<DefId>, String, Span)>> {
        f.generics
            .iter()
            .map(|gp| {
                gp.bounds
                    .iter()
                    .map(|bname| {
                        let tid = self
                            .hir
                            .symbols
                            .get(bname)
                            .copied()
                            .filter(|id| self.hir.traits.contains_key(id));
                        (tid, bname.clone(), gp.span)
                    })
                    .collect()
            })
            .collect()
    }

    fn collect_fn_signature(&mut self, def_id: DefId, f: &HirFn) -> bool {
        // Generic helpers specialize at Slime call sites. A host importing a
        // symbol has no type arguments to supply, even for a phantom parameter.
        if f.attrs.export.is_some() {
            if let Some(param) = f.generics.first() {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot export generic function `{}` with a single ABI signature",
                        f.name
                    ))
                    .with_code("E0611")
                    .with_primary(param.span, "generic parameter on an exported function")
                    .with_help("move `@export` to a non-generic wrapper that calls this function with concrete types"),
                );
            }
        }
        let mut has_default = false;
        let mut params = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let ty = if let Some(t) = &p.ty {
                self.lower_hir_type(t)
            } else if p.is_self {
                f.owner
                    .map(|o| self_type_for_def(self.hir, o))
                    .unwrap_or(Ty::Error)
            } else {
                Ty::Error
            };
            if matches!(&ty, Ty::Range(elem) if !matches!(elem.as_ref(), Ty::Int(_) | Ty::TypeParam(..))) {
                self.diagnostics.push(Diagnostic::error("Range requires an integer element type")
                    .with_code("E0304").with_primary(p.span, "expected Range of integers"));
            }
            if let Ty::ColumnsView { elem, fields } = &ty {
                self.validate_columns_view_fields(elem, fields, p.span);
            }
            if p.default.is_some() {
                has_default = true;
            }
            self.local_types.insert(p.local, ty.clone());
            params.push((
                p.name.clone(),
                p.mode,
                ty,
                p.default.is_some(),
                p.refinement.clone(),
            ));
        }
        let ret = f
            .ret
            .as_ref()
            .map(|t| self.lower_hir_type(t))
            .unwrap_or(Ty::Unit);
        let generic_bounds = self.resolve_generic_bounds(f);
        let mut loan_diags = Vec::new();
        let return_loans = views::resolve_return_loans(self.hir, f, &ret, &mut loan_diags, true);
        for d in loan_diags {
            self.diagnostics.push(d);
        }
        self.fn_sigs.insert(
            def_id,
            FnSigInfo {
                params,
                ret,
                return_loans,
                needs: f.needs.clone(),
                num_generics: f.generics.len(),
                impl_generics_count: f.impl_generics_count,
                generic_bounds,
            },
        );
        has_default
    }

    fn collect_signatures(&mut self) -> bool {
        let mut has_defaults = false;
        for (&def_id, f) in &self.hir.fns {
            if self.collect_fn_signature(def_id, f) {
                has_defaults = true;
            }
        }
        for (&def_id, c) in &self.hir.consts {
            self.const_types.insert(def_id, self.lower_hir_type(&c.ty));
        }
        has_defaults
    }

    // -------------------------------------------------------------------------
    // @copy, @world, conflicting impl, and field/param refinement validation
    // -------------------------------------------------------------------------

    fn validate_type_contracts(&mut self) {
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

        layout_cycles::check(self.hir, &mut self.diagnostics);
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

    fn find_non_copy_path(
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

    fn find_non_world_path(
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

    fn check_refinement_pred(&mut self, pred: &HirExpr, field_ty: &Ty) {
        // Bind `self` local introduced during lowering.
        self.bind_self_in_expr(pred, field_ty);
        let pty = self.check_expr(pred, Some(&Ty::Bool));
        if !self.tctx.unify(&pty, &Ty::Bool) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`where` refinement predicate must have type `bool`, found `{}`",
                    self.tctx.zonk(&pty, true).display(self.hir)
                ))
                .with_code("E0501")
                .with_primary(pred.span, "expected boolean predicate"),
            );
        }
    }

    fn bind_self_in_expr(&mut self, expr: &HirExpr, ty: &Ty) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 && segments[0] == "self" => {
                self.local_types.insert(*lid, ty.clone());
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.bind_self_in_expr(lhs, ty);
                self.bind_self_in_expr(rhs, ty);
            }
            HirExprKind::Unary { expr, .. } | HirExprKind::Try(expr) => {
                self.bind_self_in_expr(expr, ty);
            }
            HirExprKind::Call { callee, args, .. } => {
                self.bind_self_in_expr(callee, ty);
                for a in args {
                    self.bind_self_in_expr(&a.value, ty);
                }
            }
            _ => {}
        }
    }

    fn check_literal_refinement(&mut self, pred: &HirExpr, value: &HirExpr, target_name: &str) {
        let Some(num) = eval_const_f64(value) else {
            return;
        };
        if let Some(false) = eval_refinement_on_f64(pred, num) {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "refinement violation for `{target_name}`: literal value `{num}` violates `where` predicate"
                ))
                .with_code("E0501")
                .with_primary(value.span, "violates refinement constraint")
                .with_secondary(pred.span, "declared `where` invariant"),
            );
        }
    }

    // -------------------------------------------------------------------------
    // Top-level item checking
    // -------------------------------------------------------------------------

    fn check_all_items(&mut self, reused: &HashSet<DefId>) {
        // Keep HIR access independent of mutable checker state. A full
        // recheck must inspect every body, but need not clone their syntax.
        let hir = self.hir;
        self.shader_only = gpu_resources::validate(self.hir, &mut self.diagnostics);
        if !self.hir.consts.is_empty() {
            let consts: Vec<_> = self.hir.consts.values().cloned().collect();
            for c in &consts {
                if let Some(ref val) = c.value {
                    let expected = self.const_types.get(&c.def_id).cloned().unwrap_or(Ty::Error);
                    let got = self.check_expr(val, Some(&expected));
                    if !self.tctx.unify_coerce(&got, &expected) {
                        self.type_mismatch(val.span, &expected, &got);
                    }
                }
            }
        }

        self.check_function_value_bounds();
        let mut fn_ids: Vec<DefId> = self.hir.fns.keys().copied().collect();
        fn_ids.sort();
        for def_id in fn_ids {
            if reused.contains(&def_id) {
                continue;
            }
            if let Some(f) = hir.fns.get(&def_id) {
                if self.hir.def(def_id).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn) {
                    self.check_extern_def(def_id, f.span);
                    self.check_native_memory_signature(f);
                    continue;
                }
                self.check_fn(f);
            }
        }

        for t in &self.hir.tests {
            if reused.contains(&t.def_id) {
                continue;
            }
            self.check_test_item(t);
        }
    }

    fn check_forall_param_ty(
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
                        "type `{other:?}` is not supported in `forall` property test parameters"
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

    // HIR ranges include untyped nodes such as blocks, statements and
    // argument wrappers. Reserve conservatively to avoid repeatedly moving
    // the type table while checking a large body.
    fn reserve_body_types(&mut self, nodes: &std::ops::Range<u32>) {
        self.expr_types.reserve(nodes.len() / 2);
    }

    fn check_test_item(&mut self, t: &slime_hir::HirTest) {
        self.reserve_body_types(&t.node_ids);
        self.in_test = true;
        self.in_entry_point = true;
        self.current_fn_id = None;
        self.transfer_owner = Some((t.def_id, t.node_ids.start, t.span.start));
        self.current_test_callees.clear();
        self.in_scope_locals.clear();
        self.cur_ret_ty = None;
        self.current_fn_params.clear();
        self.active_type_param_bounds.clear();
        self.active_caps = t.needs.iter().cloned().collect();
        self.active_caps.insert("Console".to_owned());
        self.check_entry_point_caps(&t.needs, t.span);
        if t.replay.is_some() && self.hir.capabilities.contains_key("Clock") {
            self.diagnostics.push(
                Diagnostic::error("a replay fixture requires the built-in Clock capability")
                    .with_code("E0315")
                    .with_primary(t.span, "Clock is declared by this module"),
            );
        }
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
        for p in &t.params {
            let ty = self.lower_hir_type(&p.ty);
            let mut visited = HashSet::new();
            let _ = self.check_forall_param_ty(&ty, p.span, &mut visited);
            self.local_types.insert(p.local, ty);
            self.push_scope_local(p.local);
        }
        let _ = self.check_block(&t.body, None);
        self.check_function_value_bounds();
        if !self.closure_captures.is_empty() {
            self.check_closure_var_exclusivity(&t.body);
        }
        {
            let mut loan_diags = Vec::new();
            views::check_caller_loans(
                self.hir,
                &[],
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_trait_ids,
                &self.mut_access_exprs,
                &self.move_access_exprs,
                &self.borrowed_views,
                &self.closure_captures,
                &t.body,
                &mut loan_diags,
            );
            for d in loan_diags {
                self.diagnostics.push(d);
            }
        }
        if self.module_has_linear {
            linear::check_test(
                self.hir,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_type_args,
                &self.tctx,
                t,
                &mut self.diagnostics,
            );
        }
        let test_callees = std::mem::take(&mut self.current_test_callees);
        if !test_callees.is_empty() {
            self.test_roots.push((t.name.clone(), test_callees));
        }
        self.in_test = false;
        self.in_entry_point = false;
        self.in_scope_locals.clear();
        self.active_caps.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
    }

    fn check_fn(&mut self, f: &HirFn) {
        let Some(ref body) = f.body else {
            return;
        };
        self.reserve_body_types(&f.node_ids);
        let sig = self.fn_sigs.get(&f.def_id).cloned();
        let ret_ty = sig.as_ref().map(|s| s.ret.clone()).unwrap_or(Ty::Unit);

        if f.attrs.is_step {
            for cap in &f.needs {
                if matches!(cap.as_str(), "Gpu" | "Window" | "Fs" | "Net" | "Audio") {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`@step` function `{}` cannot require capability `{cap}`",
                            f.name
                        ))
                        .with_code("E0315")
                        .with_primary(f.span, "presentation/IO capabilities are forbidden in `@step`")
                        .with_help("move rendering, window, audio, and file I/O outside `@step`"),
                    );
                }
            }
        }

        for p in &f.params {
            if let Some(ref pred) = p.refinement {
                let pty = self.local_types.get(&p.local).cloned().unwrap_or(Ty::Error);
                self.check_refinement_pred(pred, &pty);
            }
        }

        self.cur_ret_ty = Some(ret_ty.clone());
        self.current_fn_params = f.params.iter().map(|p| p.local).collect();
        self.active_type_param_bounds.clear();
        self.active_const_params.clear();
        if let Some(ref s) = sig {
            for (gp, bounds) in f.generics.iter().zip(s.generic_bounds.iter()) {
                self.active_type_param_bounds
                    .insert(gp.index, bounds.clone());
                if gp.is_const {
                    self.active_const_params.insert(gp.index);
                }
            }
        }
        self.in_test = false;
        self.in_entry_point = f.name == "main" && f.owner.is_none() && f.trait_id.is_none();
        if self.in_entry_point && f.attrs.gpu_stage.is_none() && !f.params.is_empty() {
            let valid_c_main = sig.as_ref().is_some_and(|s| {
                s.params.len() == 2
                    && s.params[0].2 == Ty::Int(IntTy::I32)
                    && s.params[1].2 == Ty::Int(IntTy::Usize)
                    && s.ret == Ty::Int(IntTy::I32)
            });
            if !valid_c_main {
                self.diagnostics.push(
                    Diagnostic::error("invalid `main` signature")
                        .with_code("E0301")
                        .with_primary(
                            f.span,
                            "expected `fn main()`, `fn main() -> T`, or `fn main(argc: i32, argv: usize) -> i32`",
                        )
                        .with_help(
                            "add `-> i32` and return an exit code (e.g. `0`), or remove the parameters",
                        ),
                );
            }
        }
        self.current_fn_id = Some(f.def_id);
        self.transfer_owner = Some((f.def_id, f.node_ids.start, f.span.start));
        self.in_scope_locals.clear();
        for p in &f.params {
            self.push_scope_local(p.local);
        }
        self.in_step = f.attrs.is_step;
        self.current_gpu_stage = f.attrs.gpu_stage;
        self.cur_is_no_alloc = f.attrs.is_no_alloc;
        self.cur_fn_has_on_cancel = f.attrs.is_on_cancel;
        for p in &f.params {
            if let Some(pty) = p.ty.as_ref() {
                let lowered = self.lower_hir_type(pty);
                self.reject_t10_in_restricted_fn(&lowered, p.span);
                self.check_ptr_ty_trusted(&lowered, p.span);
            }
        }
        if let Some(rty) = f.ret.as_ref() {
            let lowered = self.lower_hir_type(rty);
            self.reject_t10_in_restricted_fn(&lowered, rty.span);
            self.check_ptr_ty_trusted(&lowered, rty.span);
        }
        self.active_caps = f.needs.iter().cloned().collect();
        let is_boundary = f.vis.is_pub() || f.attrs.export.is_some() || self.in_entry_point || self.in_step || self.current_gpu_stage.is_some();
        if !is_boundary {
            if let Some(inf) = self.inferred_caps.get(&f.def_id) {
                self.active_caps.extend(inf.iter().cloned());
            }
        }
        if self.in_entry_point {
            self.check_entry_point_caps(&f.needs, f.span);
        }
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();

        let saved_moved = self.moved_locals.clone();
        let saved_views = self.borrowed_views.clone();
        for (idx, p) in f.params.iter().enumerate() {
            if let Some(default) = &p.default {
                let mut free = Vec::new();
                collect_expr_free_locals(default, &HashSet::new(), &mut free);
                for (lid, def_span) in free {
                    if f.params[idx..].iter().any(|later| later.local == lid) {
                        let name = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "default argument for `{}` cannot reference `{name}` before it is evaluated",
                                p.name
                            ))
                            .with_code("E0301")
                            .with_primary(def_span, "parameter is not yet available in this default"),
                        );
                    }
                }
                let ty = self.local_types.get(&p.local).cloned().unwrap_or(Ty::Error);
                let actual = self.check_expr(default, Some(&ty));
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(lid),
                } = &default.kind
                {
                    if segments.len() == 1
                        && f.params[..idx].iter().any(|prev| prev.local == *lid)
                        && !matches!(self.tctx.resolve(&ty), Ty::Slice(_) | Ty::Str)
                        && !self.copy_proven(&self.tctx.zonk(&actual, true))
                    {
                        let name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "default argument for `{}` cannot move earlier parameter `{name}`",
                                p.name
                            ))
                            .with_code("E0407")
                            .with_primary(default.span, "cannot move earlier non-Copy parameter in default"),
                        );
                    }
                }
                for prev in &f.params[..idx] {
                    if !saved_moved.contains_key(&prev.local) {
                        if let Some(&moved_at) = self.moved_locals.get(&prev.local) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "default argument for `{}` cannot move earlier parameter `{}`",
                                    p.name, prev.name
                                ))
                                .with_code("E0407")
                                .with_primary(moved_at, "parameter moved inside default expression"),
                            );
                        }
                    }
                }
                if !self.tctx.unify_coerce(&actual, &ty) {
                    self.type_mismatch(default.span, &ty, &actual);
                }
            }
        }
        self.moved_locals = saved_moved;
        self.borrowed_views = saved_views;
        let body_ty = self.check_block(body, Some(&ret_ty));
        if ret_ty != Ty::Unit && !self.tctx.unify_coerce(&body_ty, &ret_ty) {
            let tail_span = body.tail.as_ref().map(|t| t.span).unwrap_or(body.span);
            self.type_mismatch(tail_span, &ret_ty, &body_ty);
        }
        self.check_function_value_bounds();
        if let Some(ref tail) = body.tail {
            self.record_move(tail, &ret_ty);
            self.check_escaping_return(tail, &body_ty);
        }
        if !self.closure_captures.is_empty() {
            self.check_closure_var_exclusivity(body);
        }
        {
            let mut loan_diags = Vec::new();
            views::check_caller_loans(
                self.hir,
                &f.params,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_trait_ids,
                &self.mut_access_exprs,
                &self.move_access_exprs,
                &self.borrowed_views,
                &self.closure_captures,
                body,
                &mut loan_diags,
            );
            for d in loan_diags {
                self.diagnostics.push(d);
            }
        }
        if self.module_has_linear {
            linear::check_fn(
                self.hir,
                &self.local_types,
                &self.expr_types,
                &self.fn_sigs,
                &self.call_type_args,
                &self.tctx,
                f,
                &mut self.diagnostics,
            );
        }

        self.cur_ret_ty = None;
        self.current_fn_params.clear();
        self.active_type_param_bounds.clear();
        self.in_entry_point = false;
        self.current_fn_id = None;
        self.in_scope_locals.clear();
        self.in_step = false;
        self.current_gpu_stage = None;
        self.cur_is_no_alloc = false;
        self.active_caps.clear();
        self.active_mut_iters.clear();
        self.moved_locals.clear();
        self.borrowed_views.clear();
        self.escaping_closure_locals.clear();
        self.closure_captures.clear();
        self.borrowed_place_exprs.clear();
        self.non_copy_index_ids.clear();
        self.temp_row_view_ids.clear();
        self.mut_access_exprs.clear();
        self.move_access_exprs.clear();
    }

    // -------------------------------------------------------------------------
    // Blocks & statements
    // -------------------------------------------------------------------------

    fn warn_discarded_send(&mut self, expr: &HirExpr) {
        if let HirExprKind::MethodCall { base, method, .. } = &expr.kind {
            if matches!(method.as_str(), "send" | "try_send_owned" | "send_wait")
                && matches!(
                    self.expr_types.get(&base.id).map(|t| self.tctx.resolve(t)),
                    Some(Ty::Chan(_))
                )
            {
                self.diagnostics.push(
                    Diagnostic::warning(format!(
                        "unchecked fallible channel send `.{method}(...)`; handle the return value or discard explicitly"
                    ))
                    .with_code("W0401")
                    .with_primary(expr.span, "return value dropped without checking whether the send was accepted")
                    .with_help(format!("bind the result or write `let _ = <chan>.{method}(...)` to discard explicitly")),
                );
            }
        }
    }

    fn check_block(&mut self, block: &HirBlock, expected: Option<&Ty>) -> Ty {
        let saved_scope = self.in_scope_locals.len();
        for stmt in &block.stmts {
            self.check_stmt(stmt);
        }
        let ty = if let Some(ref tail) = block.tail {
            let ty = self.check_expr(tail, expected);
            // A unit block drops its tail even without a terminating semicolon.
            if matches!(expected, Some(Ty::Unit)) {
                self.warn_discarded_send(tail);
            }
            ty
        } else if matches!(block.stmts.last().map(|s| &s.kind), Some(HirStmtKind::Expr { expr, .. })
            if self.expr_types.get(&expr.id) == Some(&Ty::Never)) {
            Ty::Never
        } else {
            Ty::Unit
        };
        self.in_scope_locals.truncate(saved_scope);
        ty
    }

    fn check_stmt(&mut self, stmt: &HirStmt) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern, ty, init, is_mut, from_sources, else_branch
            } => {
                let ann_ty = ty.as_ref().map(|t| self.lower_hir_type(t));
                let init_ty = self.check_expr(init, ann_ty.as_ref());
                let final_ty = if let Some(ref ann) = ann_ty {
                    if matches!(init.kind, HirExprKind::FormatString { .. })
                        && self.tctx.resolve(ann) == Ty::Str
                    {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "format string produces an owned `String`, not borrowed `str`",
                            )
                            .with_code("E0301")
                            .with_primary(init.span, "expected `str`, found `String`")
                            .with_help("use `String` or `@no_alloc` `fmt_into(mut buf, \"...\")`"),
                        );
                    } else if !self.can_coerce_t10(&init_ty, ann)
                        && !self.tctx.unify_coerce(&init_ty, ann)
                    {
                        self.type_mismatch(init.span, ann, &init_ty);
                    }
                    self.reject_t10_in_restricted_fn(ann, init.span);
                    self.check_ptr_ty_trusted(ann, init.span);
                    ann.clone()
                } else {
                    self.reject_t10_in_restricted_fn(&init_ty, init.span);
                    init_ty
                };
                if matches!(
                    self.tctx.resolve(&final_ty),
                    Ty::ComptimeField | Ty::ComptimeVariant
                ) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "comptime reflection descriptor cannot be bound or escape its `comptime for` loop",
                        )
                        .with_code("E0313")
                        .with_primary(init.span, "project a property (`.name`, `.ty`, `.index`) or field (`val.(f)`) instead"),
                    );
                }
                if let Some(fallback) = else_branch {
                    let outer = std::mem::replace(&mut self.conditional_writes, true);
                    let result = self.check_block(fallback, None);
                    self.conditional_writes = outer;
                    if self.tctx.resolve(&result) != Ty::Never {
                        self.diagnostics.push(Diagnostic::error("the else block must exit on pattern mismatch")
                            .with_code("E0314").with_primary(fallback.span, "bindings would be uninitialized")
                            .with_help("return, break, continue, or use match to produce a value"));
                    }
                }
                // Moving a non-Copy local into a new `let` binding marks the source moved.
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(src_id),
                } = &init.kind
                {
                    if segments.len() == 1
                        && !matches!(final_ty, Ty::Slice(_) | Ty::Str | Ty::Fn { .. })
                        && !self.tctx.zonk(&final_ty, true).is_copy(self.hir) {
                        self.record_move(init, &final_ty);
                        self.moved_locals.insert(*src_id, init.span);
                    }
                } else {
                    self.record_move(init, &final_ty);
                }
                self.bind_pattern(pattern, &final_ty);
                if else_branch.is_none()
                    && !matches!(pattern.kind, HirPatternKind::Binding { subpattern: None, .. } | HirPatternKind::Wildcard)
                    && !crate::exhaust::is_irrefutable(self.hir, &self.tctx.zonk(&final_ty, true),
                        pattern, self.pointer_width, &|t| self.lower_hir_type(t))
                {
                    self.invalid_pattern(pattern.span, "refutable binding requires if let, let else or match");
                }
                if matches!(self.tctx.resolve(&final_ty), Ty::Slice(_))
                    && !matches!(&init.kind, HirExprKind::MethodCall { method, .. } if method=="as_mut_slice") {
                    collect_pat_locals(pattern, &mut self.shared_slices);
                }
                // Track borrowed slice/view bindings back to their owner for refill/escape safety
                // (empty owners list marks proven static UTF-8 literals so `let s = text(); s` can return).
                let resolved_final = self.tctx.resolve(&final_ty);
                let bad_dyn_collection = match &resolved_final {
                    Ty::VecList(e) | Ty::Set(e) | Ty::Table(e) | Ty::Columns(e) => {
                        t10::contains_dyn_trait(self.hir, e)
                    }
                    Ty::Map(k, v) => {
                        t10::contains_dyn_trait(self.hir, k) || t10::contains_dyn_trait(self.hir, v)
                    }
                    _ => false,
                };
                if bad_dyn_collection {
                    self.diagnostics.push(
                        Diagnostic::error("borrowed `dyn Trait` cannot be stored in an owned collection")
                            .with_code("E0401")
                            .with_primary(pattern.span, "use `Box<dyn Trait>` for owned collections"),
                    );
                }
                let view_ty = self.tctx.zonk(&resolved_final, false);
                if views::contains_return_view_in(self.hir, &view_ty) {
                    let owners = match &pattern.kind {
                        HirPatternKind::Binding { local, .. } => self.binding_sources(*local, init),
                        _ => self.view_sources(init),
                    };
                    if !owners.is_empty() || self.is_static_view_expr(init) {
                        let col_fields = self.expr_projected_fields(init);
                        self.record_borrowed_view_pattern(pattern, &owners, col_fields.as_deref());
                        let can_snapshot = resolved_final == Ty::Str && !self.cur_is_no_alloc
                            && !is_mut && ty.is_none() && from_sources.is_empty() && else_branch.is_none();
                        if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
                            if let Some(view) = self.borrowed_views.get_mut(local) {
                                view.string_init = can_snapshot.then_some(init.span);
                            }
                        }
                    }
                    let alias_places = self.view_alias_places(init);
                    if !alias_places.is_empty() {
                        self.record_pattern_view_aliases(pattern, &alias_places, false);
                    }
                }
                if let HirPatternKind::Binding { local, subpattern: None, .. } = &pattern.kind {
                    if matches!(view_ty, Ty::Named(..) | Ty::Array(..)) {
                        self.bind_view_fields(*local, &view_ty, init);
                    }
                    if self.view_loops.active && self.borrowed_views.contains_key(local) {
                        self.view_loops.record(*local, &[], init, &self.local_types);
                    }
                }
                self.record_escaping_closure_let(pattern, init);
                self.record_closure_captures_let(pattern, init);
                if self.temp_row_view_ids.contains(&init.id) {
                    // Edition 0.4 row borrows are expression-scoped. Edition
                    // 0.5 can retain them when a local owner can be tracked.
                    let edition = self.hir.source_editions.get(&init.span.file).copied().unwrap_or(self.edition);
                    let backed_by_local = edition == Edition::V05 && !is_mut && !self.view_sources(init).is_empty();
                    if !backed_by_local {
                        self.diagnostics.push(
                            Diagnostic::error("borrowed view of non-Copy Vec element cannot outlive the expression")
                                .with_code("E0409")
                                .with_primary(init.span, "view derived from temporary row borrow")
                                .with_help("use `v[i].field.as_str()` inline (e.g. in `==`, `println`, or a function call)"),
                        );
                    }
                }
            }
            HirStmtKind::Assign { target, op, value } => {
                if let Some(root) = self.place_root_local(target) {
                    let root_ty = self
                        .local_types
                        .get(&root)
                        .map(|t| self.tctx.resolve(t));
                    let is_through_view = !self.is_bare_local(target);
                    if let Some(info) = self.hir.local(root) {
                        if is_through_view && matches!(root_ty, Some(Ty::View(_))) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot write through read-only view `{}`",
                                    info.name
                                ))
                                .with_code("E0405")
                                .with_primary(target.span, "read-only `view` cannot be mutated")
                                .with_help(format!("use `mut {}` instead of `view`", info.name)),
                            );
                        } else if match &target.kind {
                            HirExprKind::Field { base, .. } if *op == AssignOp::Assign => self.is_shared_view(base),
                            _ => (is_through_view || *op != AssignOp::Assign) && self.is_shared_view(target),
                        } {
                            self.diagnostics.push(Diagnostic::error("cannot write through a shared slice")
                                .with_code("E0405").with_primary(target.span, "read-only view")
                                .with_help("use split_at_mut to obtain disjoint mutable views"));
                        } else if !info.is_mut
                            && !matches!(root_ty, Some(Ty::MutView(_)))
                        {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot mutate immutable binding `{}`",
                                    info.name
                                ))
                                .with_code("E0405")
                                .with_primary(target.span, "binding was not declared `mut`")
                                .with_help(format!("declare `let mut {}` or `mut {}: ...`", info.name, info.name)),
                            );
                        }
                    }
                    // Direct reassignment restores a previously moved local.
                    if *op == AssignOp::Assign && self.is_bare_local(target) {
                        self.moved_locals.remove(&root);
                    }
                    // Replacing a shared header leaves its backing storage intact.
                    if is_through_view || !self.is_shared_binding(root) {
                        self.invalidate_place_views(root, target, None, target.span);
                    } else {
                        self.check_task_write(&PlacePath::local(root), target.span);
                    }
                }
                self.borrowed_place_exprs.insert(target.id);
                self.mut_access_exprs.insert(target.id);
                // Assigning to a view slot does not read its old view. The RHS
                // still sees the old loan, including any invalidation.
                let rebind = self.place_root_local(target).filter(|id| {
                    *op == AssignOp::Assign
                        && self.is_bare_local(target)
                        && (self.is_shared_binding(*id)
                            || self.local_types.get(id).is_some_and(|t| {
                                let resolved = self.tctx.resolve(t);
                                views::contains_return_view_in(self.hir, &resolved)
                            }))
                });
                let projected = if *op == AssignOp::Assign {
                    view_fields::field_path(target).filter(|(id, path)| {
                        self.borrowed_views.get(id).is_some_and(|v| v.fields.iter().any(|f| f.suffix(path).is_some()))
                    })
                } else { None };
                let slot = rebind.or_else(|| projected.as_ref().map(|(id, _)| *id));
                if slot.is_some() {
                    self.view_access = Some(view_fields::Access::Write);
                }
                let raw_t_ty = self.check_expr(target, None);
                // Reject assigning to duplicate swizzle lanes (`p.xx = ...`).
                if let HirExprKind::Field {
                    base,
                    field,
                    field_span,
                } = &target.kind
                {
                    if has_duplicate_chars(field) && is_swizzle_name(field)
                        && self.expr_types.get(&base.id).is_some_and(|ty| matches!(self.tctx.resolve(ty), Ty::Vec(_, _)))
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot assign to swizzle `.{field}` with duplicate components"
                            ))
                            .with_code("E0306")
                            .with_primary(*field_span, "duplicate swizzle lane"),
                        );
                    }
                }
                let t_ty = match self.tctx.resolve(&raw_t_ty) {
                    Ty::MutView(inner) => *inner,
                    other => other,
                };
                let is_shift = matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign);
                let v_ty = self.check_binary_rhs(op_to_bin(*op), &t_ty, value);
                if *op == AssignOp::Assign {
                    self.record_move(value, &t_ty);
                }
                if is_shift || matches!(op, AssignOp::AddAssign | AssignOp::SubAssign | AssignOp::MulAssign | AssignOp::DivAssign | AssignOp::RemAssign) {
                    let res = self.check_binary_types(op_to_bin(*op), &t_ty, &v_ty, stmt.span);
                    if !self.tctx.unify(&t_ty, &res) {
                        self.type_mismatch(value.span, &t_ty, &v_ty);
                    }
                } else if !self.tctx.unify_coerce(&v_ty, &t_ty) {
                    self.type_mismatch(value.span, &t_ty, &v_ty);
                } else if let Some((id, path)) = projected {
                    self.view_loops.record(id, &path, value, &self.local_types);
                    self.rebind_view_fields(id, &path, value);
                } else if let Some(id) = rebind {
                    if self.temp_row_view_ids.contains(&value.id) {
                        self.diagnostics.push(
                            Diagnostic::error("borrowed view of non-Copy Vec element cannot outlive the expression")
                                .with_code("E0409")
                                .with_primary(value.span, "view derived from temporary row borrow"),
                        );
                    }
                    self.view_loops.record(id, &[], value, &self.local_types);
                    let sources = self.binding_sources(id, value);
                    if !sources.is_empty() || self.is_static_view_expr(value) {
                        let aliases = self.view_alias_places(value);
                        let prior = self.borrowed_views.get(&id).cloned().unwrap_or_default();
                        let mut next = BorrowedViewInfo {
                            sources,
                            view_aliases: aliases,
                            ..BorrowedViewInfo::default()
                        };
                        if !prior.fields.is_empty() {
                            let mut info = prior;
                            for field in &mut info.fields {
                                field.sources = next.sources.clone();
                                field.invalidated_at = None;
                            }
                            info.sources = next.sources.clone();
                            info.view_aliases = next.view_aliases.clone();
                            info.invalidated_at = None;
                            next = info;
                            next.refresh_sources();
                        }
                        let view = self.borrowed_views.entry(id).or_default();
                        self.view_branches.changing(id, view);
                        if self.conditional_writes {
                            loan_flow::Join::join(view, &next);
                        } else {
                            *view = next;
                        }
                    }
                } else if *op == AssignOp::Assign && !self.is_bare_local(target) {
                    self.record_stored_view_into(target, value, stmt.span);
                }
            }
            HirStmtKind::Expr { expr, .. } => {
                let _ = self.check_expr(expr, None);
                self.warn_discarded_send(expr);
            }
            HirStmtKind::WorkgroupVar { local, name: _, ty } => {
                if self.current_gpu_stage != Some(slime_hir::GpuStage::Compute) {
                    self.diagnostics.push(
                        Diagnostic::error("`@workgroup_var` is only legal inside `@gpu(compute)` functions")
                            .with_code("E0331")
                            .with_primary(stmt.span, "expected `@gpu(compute)` entry point"),
                    );
                }
                let lowered = self.lower_hir_type(ty);
                if matches!(
                    self.tctx.resolve(&lowered),
                    Ty::Slice(_) | Ty::Table(_) | Ty::Columns(_) | Ty::GpuResource(_)
                ) {
                    self.diagnostics.push(
                        Diagnostic::error("`@workgroup_var` requires a fixed-size or scalar/vector/struct type")
                            .with_code("E0331")
                            .with_primary(ty.span, "unsized or host type is not allowed in workgroup memory"),
                    );
                }
                self.local_types.insert(*local, lowered);
            }
            HirStmtKind::Item => {}
        }
    }

    // -------------------------------------------------------------------------
    // Expressions
    // -------------------------------------------------------------------------

    fn record_integer(&mut self, id: HirId, span: Span, literal: &Literal, negated: bool) {
        if let Literal::Int { base, text, .. } = literal {
            let magnitude = u64::from_str_radix(&text.replace('_', ""), base.radix()).ok();
            self.integers.push(IntegerLiteral { id, span, magnitude, negated });
        }
    }

    fn check_expr(&mut self, expr: &HirExpr, expected: Option<&Ty>) -> Ty {
        self.check_signed_expr(expr, expected, false)
    }

    fn check_signed_expr(&mut self, expr: &HirExpr, expected: Option<&Ty>, negated: bool) -> Ty {
        if let HirExprKind::Literal(lit) = &expr.kind {
            self.record_integer(expr.id, expr.span, lit, negated);
        }
        let outer = self.conditional_writes;
        self.conditional_writes |= views::may_skip_or_repeat(expr);
        let outer_loop = self.view_loops.begin(expr);
        let ty = self.check_expr_inner(expr, expected);
        if outer_loop {
            if let Some(bindings) = self.view_loops.finish() {
                bindings.solve(|id, path, value| self.propagate_loop_view(id, path, value));
            }
        }
        self.conditional_writes = outer;
        if self.non_copy_index_ids.contains(&expr.id)
            && !self.borrowed_place_exprs.contains(&expr.id)
            && !matches!(expected, Some(Ty::View(_) | Ty::MutView(_)))
        {
            let resolved = self.tctx.zonk(&ty, true);
            if !matches!(
                resolved,
                Ty::Infer(_) | Ty::TypeParam(..) | Ty::Error | Ty::Str | Ty::Slice(_) | Ty::View(_)
            ) && !resolved.is_copy(self.hir)
            {
                self.diagnostics.push(
                    Diagnostic::error("cannot copy non-Copy element out of collection")
                        .with_code("E0401")
                        .with_primary(
                            expr.span,
                            "use `pop`, `remove`, `swap_remove`, or `retain_mut` instead",
                        ),
                );
                self.expr_types.insert(expr.id, Ty::Error);
                return Ty::Error;
            }
        }
        self.expr_types.insert(expr.id, ty.clone());
        ty
    }

    fn check_expr_inner(&mut self, expr: &HirExpr, expected: Option<&Ty>) -> Ty {
        match &expr.kind {
            HirExprKind::Literal(lit) => match lit {
                Literal::Int { suffix, .. } => match suffix.as_deref() {
                    Some(s) => IntTy::from_suffix(s)
                        .map(Ty::Int)
                        .unwrap_or(Ty::Error),
                    None => self.tctx.fresh(InferKind::Int),
                },
                Literal::Float { suffix, .. } => match suffix.as_deref() {
                    Some(s) => FloatTy::from_suffix(s)
                        .map(Ty::Float)
                        .unwrap_or(Ty::Error),
                    None => self.tctx.fresh(InferKind::Float),
                },
                Literal::String(s) => {
                    if self.hir.source_editions.get(&expr.span.file).copied().unwrap_or(self.edition) == Edition::V04 {
                        self.warn_v04_interpolation_braces(s, expr.span);
                    }
                    if expected.is_some_and(|e| self.tctx.resolve(e) == Ty::String) {
                        self.coerced_string_literals.insert(expr.id);
                        Ty::String
                    } else {
                        Ty::Str
                    }
                }
                Literal::RawString { .. } => {
                    if expected.is_some_and(|e| self.tctx.resolve(e) == Ty::String) {
                        self.coerced_string_literals.insert(expr.id);
                        Ty::String
                    } else {
                        Ty::Str
                    }
                }
                Literal::Char(_) => Ty::Char,
                Literal::Bool(_) => Ty::Bool,
            },
            HirExprKind::Path { segments, res } => {
                self.check_path_res(expr.id, segments, res, expr.span, expected)
            }
            HirExprKind::EnumShorthand { name, args } => {
                self.check_enum_shorthand(name, args.as_deref(), expected, expr.span)
            }
            HirExprKind::Tuple(elems) if elems.is_empty() => Ty::Unit,
            HirExprKind::Tuple(elems) => {
                let exp_elems = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Tuple(ts) if ts.len() == elems.len() => Some(ts),
                    _ => None,
                });
                let tys = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let ty = self.check_expr(e, exp_elems.as_ref().and_then(|ts| ts.get(i)));
                        self.record_move(e, &ty);
                        ty
                    })
                    .collect();
                Ty::Tuple(tys)
            }
            HirExprKind::Array(elems) => {
                let wants_vec = expected.is_some_and(|e| matches!(self.tctx.resolve(e), Ty::VecList(_)));
                let exp_elem = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) => Some(*t),
                    _ => None,
                });
                let elem_ty = exp_elem.unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                for e in elems {
                    let et = self.check_expr(e, Some(&elem_ty));
                    self.record_move(e, &et);
                    if !self.tctx.unify(&et, &elem_ty) {
                        self.type_mismatch(e.span, &elem_ty, &et);
                    }
                }
                if wants_vec {
                    self.coerced_vec_literals.insert(expr.id);
                    Ty::VecList(Box::new(elem_ty))
                } else {
                    Ty::Array(Box::new(elem_ty), Some(ConstLen::Value(elems.len())))
                }
            }
            HirExprKind::ArrayRepeat {
                value,
                count,
                const_len,
            } => {
                let exp_elem = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Array(t, _) | Ty::Slice(t) => Some(*t),
                    _ => None,
                });
                let vt = self.check_expr(value, exp_elem.as_ref());
                self.record_move(value, &vt);
                let repeated = self.tctx.zonk(&vt, true);
                let arr_len = if let Some((idx, name)) = self.hir.array_const_params.get(&expr.id) {
                    Some(ConstLen::Param(*idx, name.clone()))
                } else if let Some(cexpr) = self.hir.array_const_exprs.get(&expr.id) {
                    Some(ConstLen::Expr(Box::new(cexpr.clone())))
                } else {
                    const_len.map(ConstLen::Value)
                };
                let may_repeat = matches!(arr_len, Some(ConstLen::Value(n)) if n > 1)
                    || matches!(arr_len, Some(ConstLen::Param(..) | ConstLen::Expr(..)));
                if may_repeat && !repeated.is_copy(self.hir) && !matches!(repeated, Ty::TypeParam(..)) {
                    self.diagnostics.push(Diagnostic::error(format!(
                        "array repetition would copy a non-Copy value of type `{}`", repeated.display(self.hir)))
                        .with_code("E0407").with_primary(value.span, "this initializer is evaluated once")
                        .with_help("construct each element separately or mark the type @copy when all fields can be copied"));
                }
                let ct = self.check_expr(count, Some(&Ty::Int(IntTy::Usize)));
                let _ = self.tctx.unify(&ct, &Ty::Int(IntTy::Usize));
                Ty::Array(Box::new(vt), arr_len)
            }
            HirExprKind::MapLit(entries) => {
                let kty = self.tctx.fresh(InferKind::General);
                let vty = self.tctx.fresh(InferKind::General);
                for (k, v) in entries {
                    let kt = self.check_expr(k, Some(&kty));
                    let vt = self.check_expr(v, Some(&vty));
                    self.record_move(k, &kt);
                    self.record_move(v, &vt);
                    let _ = self.tctx.unify(&kt, &kty);
                    let _ = self.tctx.unify(&vt, &vty);
                }
                Ty::Map(Box::new(kty), Box::new(vty))
            }
            HirExprKind::StructLit {
                res,
                name,
                fields,
                rest,
            } => self.check_struct_lit(res, name, fields, rest.as_deref(), expr.span),
            HirExprKind::Unary { op, expr: inner } => {
                let inner_ty = self.check_signed_expr(inner, expected, *op == UnaryOp::Neg);
                match op {
                    UnaryOp::Neg => {
                        let r = self.tctx.resolve(&inner_ty);
                        if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &r, "Neg", "neg") {
                            self.call_trait_ids.insert(expr.id, tid);
                            if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                                return sig.ret;
                            }
                        }
                        match r {
                            Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Error | Ty::Never => r,
                            Ty::Infer(v) if matches!(v.kind, InferKind::Int | InferKind::Float | InferKind::General) => r,
                            _ => {
                                self.diagnostics.push(
                                    Diagnostic::error(format!("cannot negate type `{}`", r.display(self.hir)))
                                        .with_code("E0302")
                                        .with_primary(expr.span, "invalid operand for unary `-`"),
                                );
                                Ty::Error
                            }
                        }
                    }
                    UnaryOp::Not => {
                        if !self.tctx.unify(&inner_ty, &Ty::Bool) {
                            self.type_mismatch(inner.span, &Ty::Bool, &inner_ty);
                        }
                        Ty::Bool
                    }
                    UnaryOp::BitNot => inner_ty,
                }
            }
            HirExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    self.borrowed_place_exprs.insert(lhs.id);
                    self.borrowed_place_exprs.insert(rhs.id);
                }
                let l_ty = self.check_expr(lhs, None);
                let l_resolved = self.tctx.resolve(&l_ty);
                if let Some((tname, mname)) = match op {
                    BinaryOp::Add => Some(("Add", "add")),
                    BinaryOp::Sub => Some(("Sub", "sub")),
                    BinaryOp::Mul => Some(("Mul", "mul")),
                    BinaryOp::Div => Some(("Div", "div")),
                    _ => None,
                } {
                    if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &l_resolved, tname, mname) {
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            let rhs_exp = sig.params.get(1).map(|(_, _, t, _, _)| t.clone());
                            let r_ty = self.check_expr(rhs, rhs_exp.as_ref());
                            if let Some(ref re) = rhs_exp {
                                if !self.tctx.unify_coerce(&r_ty, re) {
                                    self.type_mismatch(rhs.span, re, &r_ty);
                                }
                            }
                            self.call_trait_ids.insert(expr.id, tid);
                            return sig.ret;
                        }
                    }
                }
                let r_ty = self.check_binary_rhs(*op, &l_resolved, rhs);
                self.check_binary_types(*op, &l_ty, &r_ty, expr.span)
            }
            HirExprKind::Range { start, end, .. } => {
                if start.is_none() || end.is_none() {
                    self.diagnostics.push(Diagnostic::error("a range value requires both endpoints")
                        .with_code("E0322").with_primary(expr.span,"missing endpoint"));
                }
                let elem = self.tctx.fresh(InferKind::Int);
                if let Some(s) = start {
                    let st = self.check_expr(s, Some(&elem));
                    if !self.tctx.unify(&st, &elem) {
                        self.type_mismatch(s.span, &elem, &st);
                    }
                }
                if let Some(e) = end {
                    let et = self.check_expr(e, Some(&elem));
                    if !self.tctx.unify(&et, &elem) {
                        self.type_mismatch(e.span, &elem, &et);
                    }
                }
                Ty::Range(Box::new(elem))
            }
            HirExprKind::Try(inner) => {
                let inner_ty = self.check_expr(inner, None);
                match self.tctx.resolve(&inner_ty) {
                    Ty::Result(ok, err) => {
                        if !self.in_test {
                            match self.cur_ret_ty.clone().map(|r| self.tctx.resolve(&r)) {
                                Some(Ty::Result(_, ret_err)) => {
                                    if !self.tctx.unify(&err, &ret_err) {
                                        let ez = self.tctx.resolve(&err);
                                        let rz = self.tctx.resolve(&ret_err);
                                        if let Some(from_id) = t10::find_from_impl(self.hir, &rz, &ez) {
                                            self.try_from_impls.insert(expr.id, from_id);
                                        } else {
                                            self.diagnostics.push(
                                                Diagnostic::error(format!(
                                                    "`?` cannot convert error type `{}` to `{}`",
                                                    err.display(self.hir),
                                                    ret_err.display(self.hir)
                                                ))
                                                .with_code("E0313")
                                                .with_primary(expr.span, "incompatible error type")
                                                .with_help(format!(
                                                    "implement `From` for `{}` with `fn from(e: {}) -> {}`",
                                                    rz.display(self.hir),
                                                    ez.display(self.hir),
                                                    rz.display(self.hir),
                                                )),
                                            );
                                        }
                                    }
                                }
                                _ => {
                                    self.diagnostics.push(
                                        Diagnostic::error("`?` on `Result` requires enclosing function returning `Result<_, E>` (or a `test` block)")
                                            .with_code("E0313")
                                            .with_primary(expr.span, "cannot propagate `Result` here"),
                                    );
                                }
                            }
                        }
                        *ok
                    }
                    Ty::Option(some) => {
                        if !self.in_test
                            && !matches!(
                                self.cur_ret_ty.clone().map(|r| self.tctx.resolve(&r)),
                                Some(Ty::Option(_))
                            )
                        {
                            self.diagnostics.push(
                                Diagnostic::error("`?` on `Option` requires enclosing function returning `Option<_>` (or a `test` block)")
                                    .with_code("E0313")
                                    .with_primary(expr.span, "cannot propagate `Option` here"),
                            );
                        }
                        *some
                    }
                    Ty::Error | Ty::Never => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot apply `?` operator to type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0313")
                            .with_primary(expr.span, "expected `Result` or `Option`"),
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Field {
                base,
                field,
                field_span,
            } => {
                self.borrowed_place_exprs.insert(base.id);
                self.select_view_read(expr);
                let ty = self.check_field_access(base, field, *field_span);
                if self.non_copy_index_ids.contains(&base.id) {
                    self.non_copy_index_ids.insert(expr.id);
                }
                ty
            }
            HirExprKind::FieldProject {
                base,
                field_local,
                field_name,
                field_span,
            } => {
                self.borrowed_place_exprs.insert(base.id);
                let bty = self.check_expr(base, None);
                let resolved = match self.tctx.resolve(&bty) {
                    Ty::View(inner) | Ty::MutView(inner) => self.tctx.resolve(&inner),
                    other => other,
                };
                if !matches!(resolved, Ty::Named(..) | Ty::TypeParam(..) | Ty::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "comptime field projection requires a struct value, found `{}`",
                            resolved.display(self.hir)
                        ))
                        .with_code("E0313")
                        .with_primary(*field_span, "not a struct"),
                    );
                }
                if !matches!(self.comptime_env.get(field_local), Some(Ty::ComptimeField)) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`{field_name}` is not an active `comptime for ... in T.fields` descriptor"
                        ))
                        .with_code("E0313")
                        .with_primary(*field_span, "expected field descriptor"),
                    );
                }
                Ty::ComptimeProj
            }
            HirExprKind::MethodCall {
                base,
                method,
                method_span,
                type_args,
                args,
            } => {
                if method == "dispatch" {
                    self.saw_gpu_dispatch = true;
                }
                if method == "split_at_mut" && self.split_scrutinee != Some(expr.id) {
                    self.diagnostics.push(Diagnostic::error("mutable split views must stay inside a match arm")
                        .with_code("E0409").with_primary(expr.span, "match the split result here")
                        .with_help("use match buffer.split_at_mut(mid) { Some((mut left, mut right)) => { ... }, None => { ... } }"));
                }
                self.borrowed_place_exprs.insert(base.id);
                let ty = self.check_method_call(expr.id, base, method, *method_span, type_args, args, expected, expr.span);
                // Some builtins mutate storage without invalidating its views.
                // A task still needs exclusive access for those operations.
                if !self.task_captures.is_empty()
                    && (self.mut_access_exprs.contains(&base.id) || is_builtin_mutating_method(method))
                {
                    if let Some(place) = self.extract_place_path(base) {
                        self.check_task_write(&place, expr.span);
                    }
                }
                if self.non_copy_index_ids.contains(&base.id)
                    && matches!(self.tctx.resolve(&ty), Ty::Str | Ty::Slice(_))
                {
                    // An indexed str is already a view. Its subviews borrow
                    // the backing bytes, not the Vec slot holding the descriptor.
                    let edition = self.hir.source_editions.get(&expr.span.file).copied().unwrap_or(self.edition);
                    let indexed_str = edition == Edition::V05
                        && matches!(base.kind, HirExprKind::Index { .. })
                        && self.expr_types.get(&base.id).is_some_and(|t| self.tctx.resolve(t) == Ty::Str);
                    if !indexed_str {
                        self.temp_row_view_ids.insert(expr.id);
                    }
                }
                ty
            }
            HirExprKind::TypeApply { expr: inner, type_args } => {
                let lowered: Vec<Ty> = type_args.iter().map(|t| self.lower_hir_type(t)).collect();
                if let HirExprKind::Path {
                    res: Resolution::Builtin(sym @ (BuiltinSym::Table | BuiltinSym::Columns | BuiltinSym::Vec | BuiltinSym::Map | BuiltinSym::Set | BuiltinSym::Owned)),
                    ..
                } = &inner.kind
                {
                    let count = if *sym == BuiltinSym::Map { 2 } else { 1 };
                    if lowered.len() != count {
                        self.diagnostics.push(Diagnostic::error(format!("expected {count} type arguments"))
                            .with_code("E0309").with_primary(expr.span,"incorrect type argument count"));
                    }
                    return Ty::TypeRef(Box::new(Ty::from_builtin(*sym, lowered).unwrap_or(Ty::Error)));
                }
                if let HirExprKind::Path {
                    res: Resolution::Def(def_id),
                    ..
                } = &inner.kind
                {
                    if self.hir.structs.contains_key(def_id) || self.hir.enums.contains_key(def_id) {
                        return Ty::TypeRef(Box::new(Ty::Named(*def_id, lowered)));
                    }
                }
                self.check_expr(inner, None)
            }
            HirExprKind::Call {
                callee,
                type_args,
                args,
            } => self.check_call(expr.id, callee, type_args, args, expected, expr.span),
            HirExprKind::Index { base, index } => {
                self.select_view_read(expr);
                self.borrowed_place_exprs.insert(base.id);
                let bty = self.check_expr(base, None);
                let bty_unwrapped = match self.tctx.resolve(&bty) {
                    Ty::View(inner) | Ty::MutView(inner) => *inner,
                    other => other,
                };
                if let HirExprKind::Range { start, end, inclusive } = &index.kind {
                    let width = Ty::Int(IntTy::Usize);
                    for bound in start.iter().chain(end.iter()) {
                        let got = self.check_expr(bound, Some(&width));
                        if !self.tctx.unify(&got, &width) {
                            self.type_mismatch(bound.span, &width, &got);
                        }
                    }
                    self.expr_types.insert(index.id, Ty::Range(Box::new(width)));
                    if *inclusive && end.is_none() {
                        self.diagnostics.push(Diagnostic::error("an inclusive slice needs an end index")
                            .with_code("E0304").with_primary(index.span, "provide an upper bound or use .."));
                    }
                    if let Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) = bty_unwrapped {
                        return Ty::Slice(elem);
                    }
                    if matches!(bty_unwrapped, Ty::String | Ty::Str) {
                        return Ty::Str;
                    }
                    self.diagnostics.push(Diagnostic::error("range indexing requires an array, slice, String, or str")
                        .with_code("E0304").with_primary(base.span, "not contiguous storage"));
                    return Ty::Error;
                }
                if let Some((tid, mid)) = t10::find_op_trait_method(self.hir, &bty_unwrapped, "Index", "index") {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        let i_exp = sig.params.get(1).map(|(_, _, t, _, _)| t.clone());
                        let ity = self.check_expr(index, i_exp.as_ref());
                        if let Some(ref ie) = i_exp {
                            if !self.tctx.unify_coerce(&ity, ie) {
                                self.type_mismatch(index.span, ie, &ity);
                            }
                        }
                        self.call_trait_ids.insert(expr.id, tid);
                        return sig.ret;
                    }
                }
                if let Ty::Map(k, v) = bty_unwrapped {
                    let allow_str = self.tctx.resolve(&k) == Ty::String;
                    let ity = self.check_expr(index, if allow_str { None } else { Some(&k) });
                    let ok = if allow_str {
                        let rg = self.tctx.resolve(&ity);
                        matches!(rg, Ty::String | Ty::Str | Ty::Error | Ty::Never)
                            || self.tctx.unify_coerce(&ity, &k)
                    } else {
                        self.tctx.unify_coerce(&ity, &k)
                    };
                    if !ok {
                        self.type_mismatch(index.span, &k, &ity);
                    }
                    let val_ty = self.tctx.zonk(&v, true);
                    if !matches!(val_ty, Ty::Infer(_) | Ty::TypeParam(..))
                        && !val_ty.is_copy(self.hir)
                    {
                        self.non_copy_index_ids.insert(expr.id);
                    }
                    return *v;
                }
                let ity = self.check_expr(index, None);
                let ir = self.tctx.resolve(&ity);
                if !matches!(
                    ir,
                    Ty::Int(IntTy::Usize | IntTy::U32 | IntTy::I32)
                        | Ty::Infer(crate::ty::InferVar {
                            kind: InferKind::Int | InferKind::General,
                            ..
                        })
                        | Ty::Error
                        | Ty::Never
                ) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "index must be an integer, found `{}`",
                            ir.display(self.hir)
                        ))
                        .with_code("E0304")
                        .with_primary(index.span, "invalid index type"),
                    );
                }
                match bty_unwrapped {
                    Ty::Vec(elem, _) => elem.scalar_ty(),
                    Ty::Str => Ty::Int(IntTy::U8),
                    Ty::String => {
                        self.diagnostics.push(
                            Diagnostic::error("cannot index value of type `String`")
                                .with_code("E0304")
                                .with_primary(expr.span, "choose a byte or a string slice")
                                .with_help("use `s.as_bytes()[i]` for a byte or `s.as_str()[i..j]` for a UTF-8 slice"),
                        );
                        Ty::Error
                    }
                    Ty::VecList(elem) => {
                        let elem_ty = self.tctx.zonk(&elem, true);
                        if !matches!(elem_ty, Ty::Infer(_) | Ty::TypeParam(..))
                            && !elem_ty.is_copy(self.hir)
                        {
                            self.non_copy_index_ids.insert(expr.id);
                        }
                        *elem
                    }
                    Ty::Array(elem, _) | Ty::Slice(elem) | Ty::Columns(elem) => *elem,
                    Ty::Error | Ty::Never => Ty::Error,
                    other => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot index value of type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0304")
                            .with_primary(expr.span, "not indexable"),
                        );
                        Ty::Error
                    }
                }
            }
            HirExprKind::Block(b) => self.check_block(b, expected),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                let before_moved = self.moved_locals.clone();
                self.view_branches.begin();
                let then_ty = self.check_block(then_branch, expected);
                self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || then_ty != Ty::Never);
                let then_moved = std::mem::replace(&mut self.moved_locals, before_moved.clone());
                if let Some(ref eb) = else_branch {
                    let else_ty = self.check_expr(eb, expected.or(Some(&then_ty)));
                    self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || else_ty != Ty::Never);
                    self.view_branches.end(&mut self.borrowed_views);
                    let else_moved = std::mem::replace(&mut self.moved_locals, before_moved);
                    if then_ty == Ty::Never && else_ty != Ty::Never {
                        self.moved_locals = else_moved;
                    } else if else_ty == Ty::Never && then_ty != Ty::Never {
                        self.moved_locals = then_moved;
                    } else {
                        self.moved_locals = then_moved;
                        for (k, v) in else_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    // In a slice context both branches must agree on the element
                    // type, but their backing arrays need not have the same length.
                    if let Some(slice @ Ty::Slice(_)) = expected.map(|ty| self.tctx.resolve(ty)) {
                        for (ty, span) in [(&then_ty, then_branch.span), (&else_ty, eb.span)] {
                            if !self.tctx.unify_coerce(ty, &slice) {
                                self.type_mismatch(span, &slice, ty);
                            }
                        }
                        if then_ty == Ty::Never && else_ty == Ty::Never { Ty::Never } else { slice }
                    } else {
                        if !self.tctx.unify(&then_ty, &else_ty) {
                            self.type_mismatch(eb.span, &then_ty, &else_ty);
                        }
                        if then_ty == Ty::Never { else_ty } else { then_ty }
                    }
                } else {
                    self.view_branches.finish_arm(&mut self.borrowed_views, true);
                    self.view_branches.end(&mut self.borrowed_views);
                    self.moved_locals = before_moved;
                    // A diverging arm cannot reach the implicit else join.
                    // Inside a loop, break and continue also have type Never
                    // and can carry a move to a later iteration or loop exit.
                    if then_ty != Ty::Never || !self.loops.is_empty() {
                        for (k, v) in then_moved {
                            self.moved_locals.entry(k).or_insert(v);
                        }
                    }
                    Ty::Unit
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, expected, expr.span)
            }
            HirExprKind::For {
                binders,
                iter,
                body,
            } => self.check_for(binders, iter, body, expr.span),
            HirExprKind::While { cond, body } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                self.loops.push(None);
                let _ = self.check_block(body, Some(&Ty::Unit));
                self.loops.pop();
                Ty::Unit
            }
            HirExprKind::Loop(body) => {
                let result = expected.cloned().unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                self.loops.push(Some((result.clone(), false)));
                let _ = self.check_block(body, None);
                match self.loops.pop() {
                    Some(Some((_, true))) => self.tctx.resolve(&result),
                    _ => Ty::Never,
                }
            }
            HirExprKind::Break(val) => {
                let result = match self.loops.last_mut() {
                    Some(Some((ty, seen))) => {
                        *seen = true;
                        Some(ty.clone())
                    }
                    Some(None) if val.is_none() => None,
                    other => {
                        let message = if other.is_none() { "`break` outside of a loop" }
                            else { "only `loop` can yield a break value" };
                        self.diagnostics.push(Diagnostic::error(message)
                            .with_code("E0314").with_primary(expr.span, "invalid break"));
                        None
                    }
                };
                let actual = val.as_ref().map(|v| {
                    let ty = self.check_expr(v, result.as_ref());
                    self.record_move(v, result.as_ref().unwrap_or(&ty));
                    ty
                }).unwrap_or(Ty::Unit);
                if let Some(ty) = result {
                    if !self.tctx.unify_coerce(&actual, &ty) {
                        self.type_mismatch(expr.span, &ty, &actual);
                    }
                }
                Ty::Never
            }
            HirExprKind::Continue => {
                if self.loops.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("`continue` outside of a loop")
                            .with_code("E0314")
                            .with_primary(expr.span, "not inside a loop"),
                    );
                }
                Ty::Never
            }
            HirExprKind::Return(val) if self.task_body.is_some() => {
                // The worker reports a status to its join. It cannot return a
                // borrowed result via the enclosing function's loan contract.
                if let Some(value) = val {
                    let status = Ty::Int(IntTy::I32);
                    let ty = self.check_expr(value, Some(&status));
                    if views::contains_return_view_in(self.hir, &self.tctx.zonk(&ty, true)) {
                        self.diagnostics.push(
                            Diagnostic::error("a spawned task cannot return a borrowed value")
                                .with_code("E0409")
                                .with_primary(value.span, "this view cannot leave the task")
                                .with_help("consume the view inside the task and send an owned result"),
                        );
                    } else if !self.tctx.unify_coerce(&ty, &status) {
                        self.type_mismatch(value.span, &status, &ty);
                    }
                }
                Ty::Never
            }
            HirExprKind::Return(val) => {
                let ret_exp = self.cur_ret_ty.clone();
                if let Some(v) = val {
                    let vt = self.check_expr(v, ret_exp.as_ref());
                    if let Some(ref re) = ret_exp {
                        if !self.tctx.unify_coerce(&vt, re) {
                            self.type_mismatch(v.span, re, &vt);
                        }
                    }
                    self.record_move(v, ret_exp.as_ref().unwrap_or(&vt));
                    self.check_escaping_return(v, &vt);
                } else if let Some(ref re) = ret_exp {
                    if !self.tctx.unify(&Ty::Unit, re) {
                        self.type_mismatch(expr.span, re, &Ty::Unit);
                    }
                }
                Ty::Never
            }
            HirExprKind::Assert { cond, message } => {
                let cty = self.check_expr(cond, Some(&Ty::Bool));
                if !self.tctx.unify(&cty, &Ty::Bool) {
                    self.type_mismatch(cond.span, &Ty::Bool, &cty);
                }
                if let Some(m) = message {
                    let mty = self.check_expr(m, Some(&Ty::Str));
                    if !self.tctx.unify_coerce(&mty, &Ty::Str) {
                        self.type_mismatch(m.span, &Ty::Str, &mty);
                    }
                }
                Ty::Unit
            }
            HirExprKind::Closure { params, ret, body } => {
                self.check_closure(params, ret.as_deref(), body, expected)
            }
            HirExprKind::Provide { providers, body } => {
                let prev_caps = self.active_caps.clone();
                for p in providers {
                    if let Some((cap_name, val_expr)) = t11::parse_cap_binding(p) {
                        let _ = self.check_expr(val_expr, None);
                        self.active_caps.insert(cap_name.to_owned());
                    } else {
                        let _ = self.check_expr(p, None);
                        if let Some(cap_name) = extract_provider_cap(p) {
                            self.active_caps.insert(cap_name);
                        }
                    }
                }
                let ty = self.check_block(body, expected);
                self.active_caps = prev_caps;
                ty
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.borrowed_place_exprs.insert(inner.id);
                        let got = self.check_expr(inner, None);
                        self.check_output(&got, inner.span, "format");
                    }
                }
                Ty::String
            }
            HirExprKind::ComptimeFor {
                binder,
                binder_name: _,
                target,
                kind,
                body,
            } => {
                let (target_ty, reflected_parent) = match (&kind, &target.kind) {
                    (
                        slime_syntax::ast::ReflectKind::Fields,
                        HirTypeKind::Named { res: Resolution::Local(lid), args, .. },
                    ) if args.is_empty() => (
                        self.local_types.get(lid).cloned().unwrap_or(Ty::Error),
                        self.reflected_types.get(lid).cloned(),
                    ),
                    _ => (self.lower_hir_type(target), None),
                };
                let resolved_t = self.tctx.resolve(&target_ty);
                let desc_ty = match (kind, &resolved_t) {
                    (slime_syntax::ast::ReflectKind::Fields, Ty::ComptimeVariant) => {
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Fields, Ty::Named(did, _)) => {
                        if let Some(s) = self.hir.structs.get(did) {
                            if s.fields.len() > 1024 {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "comptime reflection over `{}` exceeds fuel limit of 1024 fields",
                                        s.name
                                    ))
                                    .with_code("E0313")
                                    .with_primary(target.span, "too many fields"),
                                );
                            }
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`.fields` reflection requires a struct type, found `{}`",
                                    resolved_t.display(self.hir)
                                ))
                                .with_code("E0313")
                                .with_primary(target.span, "not a struct"),
                            );
                        }
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Variants, Ty::Named(did, _)) => {
                        if let Some(e) = self.hir.enums.get(did) {
                            if e.variants.len() > 1024 {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "comptime reflection over `{}` exceeds fuel limit of 1024 variants",
                                        e.name
                                    ))
                                    .with_code("E0313")
                                    .with_primary(target.span, "too many variants"),
                                );
                            }
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`.variants` reflection requires an enum type, found `{}`",
                                    resolved_t.display(self.hir)
                                ))
                                .with_code("E0313")
                                .with_primary(target.span, "not an enum"),
                            );
                        }
                        Ty::ComptimeVariant
                    }
                    (slime_syntax::ast::ReflectKind::Fields, Ty::TypeParam(..) | Ty::Error) => {
                        Ty::ComptimeField
                    }
                    (slime_syntax::ast::ReflectKind::Variants, Ty::TypeParam(..) | Ty::Error) => {
                        Ty::ComptimeVariant
                    }
                    (k, other) => {
                        let attr = match k {
                            slime_syntax::ast::ReflectKind::Fields => "fields",
                            slime_syntax::ast::ReflectKind::Variants => "variants",
                        };
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`.{attr}` reflection is not supported on `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0313")
                            .with_primary(target.span, "unsupported reflected type"),
                        );
                        match k {
                            slime_syntax::ast::ReflectKind::Fields => Ty::ComptimeField,
                            slime_syntax::ast::ReflectKind::Variants => Ty::ComptimeVariant,
                        }
                    }
                };
                self.local_types.insert(*binder, desc_ty.clone());
                let prev = self.comptime_env.insert(*binder, desc_ty);
                self.reflected_types.insert(*binder, reflected_parent.unwrap_or(resolved_t));
                let bty = self.check_block(body, Some(&Ty::Unit));
                self.reflected_types.remove(binder);
                if let Some(old) = prev {
                    self.comptime_env.insert(*binder, old);
                } else {
                    self.comptime_env.remove(binder);
                }
                if matches!(self.tctx.resolve(&bty), Ty::ComptimeField | Ty::ComptimeVariant) {
                    self.diagnostics.push(
                        Diagnostic::error("comptime field/variant descriptor cannot escape loop")
                            .with_code("E0313")
                            .with_primary(expr.span, "descriptor is compile-time only"),
                    );
                }
                Ty::Unit
            }
            HirExprKind::Error => Ty::Error,
        }
    }

    fn check_path_res(
        &mut self,
        id: HirId,
        segments: &[String],
        res: &Resolution,
        span: Span,
        expected: Option<&Ty>,
    ) -> Ty {
        match res {
            Resolution::Local(lid) => {
                if let Some((_, split)) = self.split_owners.iter().find(|(owner, _)| owner == lid) {
                    self.diagnostics.push(Diagnostic::error("cannot use the original buffer during a mutable split")
                        .with_code("E0404").with_primary(span, "access overlaps the split views")
                        .with_secondary(*split, "exclusive split begins here")
                        .with_help("use the left or right view inside this arm"));
                }
                if let Some(&moved_at) = self.moved_locals.get(lid) {
                    let name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                    self.diagnostics.push(
                        Diagnostic::error(format!("use of moved value `{name}` of type `{}`",
                            self.local_types.get(lid).unwrap_or(&Ty::Error).display(self.hir)))
                            .with_code("E0407")
                            .with_primary(span, "value used here after move")
                            .with_secondary(moved_at, "value moved here")
                            .with_help("use the value before moving it, or mark the type @copy if its fields support copying"),
                    );
                }
                let access = self.view_access.take();
                if let Some(view) = self.borrowed_views.get(lid).filter(|_| !matches!(access, Some(view_fields::Access::Write))) {
                    let mut selected;
                    let vinfo = if let Some(view_fields::Access::Read(path)) = access {
                        selected = BorrowedViewInfo::default();
                        for slot in &view.fields {
                            if view_fields::overlaps(&slot.path, &path) {
                                selected.sources.extend_from_slice(&slot.sources);
                                selected.invalidated_at = selected.invalidated_at.or(slot.invalidated_at);
                            }
                        }
                        &selected
                    } else { view };
                    if self.is_shared_binding(*lid) || matches!(self.local_types.get(lid), Some(Ty::Named(..) | Ty::Array(..))) {
                        if let Some(owner) = vinfo.sources.iter()
                            .find(|p| !self.in_scope_locals.contains(&p.root))
                            .and_then(|p| self.hir.local(p.root))
                        {
                            self.diagnostics.push(
                                Diagnostic::error(format!("borrowed view outlives local `{}`", owner.name))
                                    .with_code("E0409")
                                    .with_primary(span, "view used after the owner left scope")
                                    .with_secondary(owner.span, "this owner was local to an inner scope")
                                    .with_help("keep the owner in the outer scope or finish using the view inside the block"),
                            );
                        }
                    }
                    if let Some((owner, inv_span)) = vinfo.invalidated_at {
                        let view_name = self.hir.local(*lid).map(|l| l.name.as_str()).unwrap_or("?");
                        let owner_name = self
                            .hir
                            .local(owner)
                            .map(|l| l.name.as_str())
                            .unwrap_or("?");
                        let mut diag = Diagnostic::error(format!(
                                "borrowed view `{view_name}` was invalidated by mutation/refill of `{owner_name}`"
                            ))
                            .with_code("E0409")
                            .with_primary(span, "view used here after owner was mutated")
                            .with_secondary(inv_span, format!("`{owner_name}` mutated/refilled here"))
                            .with_help(format!(
                                "consume `{view_name}` before mutating `{owner_name}`, or take an explicit owned copy first"
                            ));
                        if let Some(init) = vinfo.string_init {
                            diag = diag.with_string_snapshot(init);
                        }
                        self.diagnostics.push(diag);
                    }
                }
                self.local_types.get(lid).cloned().unwrap_or(Ty::Error)
            }
            Resolution::Def(def_id) => {
                if let Some(sig) = self.fn_sigs.get(def_id) {
                    if let Some(index) = &mut self.calls {
                        index.escaped.insert(*def_id);
                    }
                    let g_vars: Vec<Ty> = (0..sig.num_generics)
                        .map(|_| self.tctx.fresh(InferKind::General))
                        .collect();
                    let params = sig
                        .params
                        .iter()
                        .map(|(_, m, t, _, _)| (*m, subst_ty(t, &g_vars)))
                        .collect();
                    let ret = subst_ty(&sig.ret, &g_vars);
                    let ty = Ty::Fn {
                        params,
                        ret: Box::new(ret),
                        needs: self.callee_caps(*def_id, &sig.needs),
                    };
                    // Keep the same inference variables as the function value.
                    // A later use of an alias can still constrain its arguments.
                    if !g_vars.is_empty() {
                        if sig.generic_bounds.iter().any(|bounds| !bounds.is_empty()) {
                            self.bounded_function_values.push((id, *def_id, span, segments.join(".")));
                        }
                        self.generic_path(id, *def_id, span, g_vars, segments);
                    }
                    return ty;
                }
                if let Some(cty) = self.const_types.get(def_id) {
                    return cty.clone();
                }
                if self.hir.structs.contains_key(def_id) || self.hir.enums.contains_key(def_id) {
                    return Ty::TypeRef(Box::new(Ty::Named(*def_id, Vec::new())));
                }
                if let Some(cap) = self.hir.def(*def_id) {
                    if self.hir.capabilities.contains_key(&cap.name) {
                        return Ty::Capability(cap.name.clone());
                    }
                }
                Ty::Error
            }
            Resolution::Variant(enum_id, vidx) => {
                if let Some(e) = self.hir.enums.get(enum_id) {
                    if let Some(v) = e.variants.get(*vidx) {
                        let args: Vec<_> = e.generics.iter().map(|_| self.tctx.fresh(InferKind::General)).collect();
                        let ret = Ty::Named(*enum_id, args.clone());
                        return match &v.kind {
                            HirVariantKind::Unit => ret,
                            HirVariantKind::Tuple(ts) => Ty::Fn {
                                params: ts
                                    .iter()
                                    .map(|t| (ParamMode::Read, subst_ty(&self.lower_hir_type(t), &args)))
                                    .collect(),
                                ret: Box::new(ret),
                                needs: Vec::new(),
                            },
                            HirVariantKind::Struct(_) => Ty::TypeRef(Box::new(ret)),
                        };
                    }
                }
                Ty::Error
            }
            Resolution::Builtin(b) => {
                if let Some(cap) = b.capability_name() {
                    return Ty::Capability(cap.to_owned());
                }
                match b {
                    BuiltinSym::GpuResource(_) | BuiltinSym::Dpdx | BuiltinSym::Dpdy
                    | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma => {
                        self.gpu_error(span, "GPU types and operations cannot be used as values");
                        Ty::Error
                    }
                    // A broken sibling branch may have type Error and supply no
                    // constraints. The expected Option still determines None.
                    BuiltinSym::None => match expected.map(|ty| self.tctx.resolve(ty)) {
                        Some(option @ Ty::Option(_)) => option,
                        _ => Ty::Option(Box::new(self.tctx.fresh(InferKind::General))),
                    },
                    BuiltinSym::Some => {
                        let t = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, t.clone())],
                            ret: Box::new(Ty::Option(Box::new(t))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Ok => {
                        let t = self.tctx.fresh(InferKind::General);
                        let e = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, t.clone())],
                            ret: Box::new(Ty::Result(Box::new(t), Box::new(e))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Err => {
                        let t = self.tctx.fresh(InferKind::General);
                        let e = self.tctx.fresh(InferKind::General);
                        Ty::Fn {
                            params: vec![(ParamMode::Read, e.clone())],
                            ret: Box::new(Ty::Result(Box::new(t), Box::new(e))),
                            needs: Vec::new(),
                        }
                    }
                    BuiltinSym::Box => Ty::TypeRef(Box::new(Ty::BoxDyn(BOX_CONSTRUCTOR))),
                    _ => {
                        if let Some(ty) = Ty::from_builtin(*b, Vec::new()) {
                            Ty::TypeRef(Box::new(ty))
                        } else {
                            Ty::Error
                        }
                    }
                }
            }
            Resolution::SelfType(Some(id)) => Ty::TypeRef(Box::new(Ty::Named(*id, Vec::new()))),
            Resolution::TypeParam(idx, _) if self.active_const_params.contains(idx) => {
                Ty::Int(IntTy::Usize)
            }
            Resolution::TypeParam(idx, name) => {
                Ty::TypeRef(Box::new(Ty::TypeParam(*idx, name.clone())))
            }
            Resolution::SelfType(None) | Resolution::Error => {
                if !segments.is_empty() && matches!(res, Resolution::Error) {
                    self.diagnostics.push(
                        Diagnostic::error(format!("cannot find value `{}` in this scope", segments.join(".")))
                            .with_code("E0211")
                            .with_primary(span, "not found in scope"),
                    );
                }
                Ty::Error
            }
        }
    }

    fn check_variant_args(
        &mut self,
        payload: &[HirType],
        type_args: &[Ty],
        args: &[HirCallArg],
        span: Span,
    ) {
        if args.len() != payload.len() {
            self.diagnostics.push(Diagnostic::error(format!(
                "variant expects {} argument(s), found {}", payload.len(), args.len()))
                .with_code("E0309").with_primary(span, "incorrect argument count"));
        }
        for (arg, field) in args.iter().zip(payload) {
            let expected = subst_ty(&self.lower_hir_type(field), type_args);
            let actual = self.check_expr(&arg.value, Some(&expected));
            self.record_move(&arg.value, &expected);
            if !self.tctx.unify_coerce(&actual, &expected) {
                self.type_mismatch(arg.span, &expected, &actual);
            }
        }
    }

    fn check_enum_shorthand(
        &mut self,
        name: &str,
        args: Option<&[HirCallArg]>,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let resolved_exp = expected.map(|e| self.tctx.resolve(e));
        if let Some(Ty::Named(enum_id, type_args)) = &resolved_exp {
            if let Some(enum_def) = self.hir.enums.get(enum_id).cloned() {
                if let Some(v) = enum_def.variants.iter().find(|v| v.name == name) {
                    match (&v.kind, args) {
                        (HirVariantKind::Unit, None) => {}
                        (HirVariantKind::Tuple(ts), Some(call_args)) => {
                            self.check_variant_args(ts, type_args, call_args, span);
                        }
                        _ => {
                            self.diagnostics.push(Diagnostic::error("incorrect variant payload")
                                .with_code("E0309").with_primary(span, "expected the declared payload shape"));
                        }
                    }
                    return Ty::Named(*enum_id, type_args.clone());
                } else {
                    self.emit_unknown_variant(&enum_def, name, ".", span);
                    return Ty::Error;
                }
            }
        }
        // Built-in sums have no user enum definition. They still require
        // the declared variant and payload. Treating the expected type as
        // the result of an arbitrary shorthand can invent a checked buffer
        // where MIR only has a unit value.
        let payload = match (&resolved_exp, name) {
            (Some(Ty::Option(_)), "None") if args.is_none() => return resolved_exp.unwrap_or(Ty::Error),
            (Some(Ty::Option(inner)), "Some")
            | (Some(Ty::Result(inner, _)), "Ok")
            | (Some(Ty::Result(_, inner)), "Err") => Some(inner.as_ref()),
            _ => None,
        };
        if let (Some(expected), Some([arg])) = (payload, args) {
            let actual = self.check_expr(&arg.value, Some(expected));
            self.record_move(&arg.value, expected);
            if !self.tctx.unify_coerce(&actual, expected) {
                self.type_mismatch(arg.span, expected, &actual);
            }
            return resolved_exp.unwrap_or(Ty::Error);
        }
        for arg in args.unwrap_or_default() {
            let _ = self.check_expr(&arg.value, None);
        }
        if payload.is_some() {
            self.diagnostics.push(Diagnostic::error("variant expects one argument")
                .with_code("E0309").with_primary(span, "incorrect variant payload"));
        } else if !matches!(resolved_exp, Some(Ty::Error)) {
            self.diagnostics.push(Diagnostic::error(format!("cannot resolve variant `.{name}`"))
                .with_code("E0305").with_primary(span, "expected an enum declaring this variant"));
        }
        Ty::Error
    }

    fn emit_unknown_variant(
        &mut self,
        enum_def: &slime_hir::HirEnum,
        name: &str,
        prefix: &str,
        span: Span,
    ) {
        let candidates: Vec<&str> = enum_def.variants.iter().map(|v| v.name.as_str()).collect();
        let mut diag = Diagnostic::error(format!(
            "enum `{}` has no variant `{prefix}{name}`",
            enum_def.name
        ))
        .with_code("E0305")
        .with_primary(span, "unknown variant");
        if let Some((best, dist)) = nearest_match(name, &candidates) {
            let max_len = name.chars().count().max(best.chars().count());
            if dist <= 3 || dist * 2 <= max_len {
                diag = diag.with_help(format!("did you mean `{}.{best}`?", enum_def.name));
            }
        }
        self.diagnostics.push(diag);
    }

    fn check_struct_lit(
        &mut self,
        res: &Resolution,
        name: &str,
        fields: &[(String, HirExpr, Span)],
        rest: Option<&HirExpr>,
        span: Span,
    ) -> Ty {
        if let Some(r) = rest {
            let _ = self.check_expr(r, None);
        }
        match res {
            Resolution::Def(def_id) => {
                let Some(sdef) = self.hir.structs.get(def_id).cloned() else {
                    for (_, e, _) in fields {
                        let _ = self.check_expr(e, None);
                    }
                    return Ty::Named(*def_id, Vec::new());
                };
                let g_vars: Vec<Ty> = (0..sdef.generics.len())
                    .map(|_| self.tctx.fresh(InferKind::General))
                    .collect();
                self.check_named_fields(
                    &sdef.name,
                    &sdef.fields,
                    &g_vars,
                    fields,
                    rest.is_some(),
                    span,
                );
                Ty::Named(*def_id, g_vars)
            }
            Resolution::Variant(enum_id, vidx) => {
                let mut g_vars = Vec::new();
                if let Some(edef) = self.hir.enums.get(enum_id).cloned() {
                    g_vars = (0..edef.generics.len())
                        .map(|_| self.tctx.fresh(InferKind::General))
                        .collect();
                    if let Some(v) = edef.variants.get(*vidx) {
                        if let HirVariantKind::Struct(vfields) = &v.kind {
                            let label = format!("{}.{}", edef.name, v.name);
                            self.check_named_fields(
                                &label,
                                vfields,
                                &g_vars,
                                fields,
                                rest.is_some(),
                                span,
                            );
                        }
                    }
                }
                Ty::Named(*enum_id, g_vars)
            }
            _ => {
                for (_, e, _) in fields {
                    let _ = self.check_expr(e, None);
                }
                self.diagnostics.push(
                    Diagnostic::error(format!("cannot find struct `{name}` in this scope"))
                        .with_code("E0211")
                        .with_primary(span, "unknown struct"),
                );
                Ty::Error
            }
        }
    }

    fn check_named_fields(
        &mut self,
        owner_name: &str,
        declared: &[HirField],
        g_vars: &[Ty],
        inits: &[(String, HirExpr, Span)],
        has_rest: bool,
        lit_span: Span,
    ) {
        let mut provided = HashSet::new();
        for (fname, fexpr, fspan) in inits {
            if !provided.insert(fname.as_str()) {
                self.diagnostics.push(Diagnostic::error(format!("field `{fname}` initialized more than once"))
                    .with_code("E0306").with_primary(*fspan, "duplicate field initializer")
                    .with_help("supply each field exactly once"));
            }
            if let Some(fdef) = declared.iter().find(|f| f.name == *fname) {
                let raw_exp = self.lower_hir_type(&fdef.ty);
                let exp_ty = if g_vars.is_empty() {
                    raw_exp
                } else {
                    subst_ty(&raw_exp, g_vars)
                };
                let got_ty = self.check_expr(fexpr, Some(&exp_ty));
                if !self.tctx.unify_coerce(&got_ty, &exp_ty) {
                    self.type_mismatch(fexpr.span, &exp_ty, &got_ty);
                }
                if !matches!(self.tctx.resolve(&exp_ty), Ty::Slice(_) | Ty::Str) {
                    self.mark_moved_if_non_copy(fexpr, &got_ty);
                }
                if let Some(ref pred) = fdef.refinement {
                    self.check_literal_refinement(pred, fexpr, &format!("{owner_name}.{fname}"));
                }
            } else {
                let _ = self.check_expr(fexpr, None);
                self.diagnostics.push(
                    Diagnostic::error(format!("struct `{owner_name}` has no field `{fname}`"))
                        .with_code("E0306")
                        .with_primary(*fspan, "unknown field"),
                );
            }
        }
        if !has_rest {
            for fdef in declared {
                if fdef.default.is_none() && !provided.contains(fdef.name.as_str()) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "missing required field `{}` in `{owner_name}` literal",
                            fdef.name
                        ))
                        .with_code("E0307")
                        .with_primary(lit_span, format!("missing field `{}`", fdef.name)),
                    );
                }
            }
        }
    }

    fn check_binary_rhs(&mut self, op: BinaryOp, lhs: &Ty, rhs: &HirExpr) -> Ty {
        // A match unifies all arms with its expected type. Infer the RHS
        // independently for vector broadcasts and matrix products, then
        // let check_binary_types enforce the element type and dimensions.
        let broadcast = match lhs {
            Ty::Vec(..) => true,
            Ty::Int(_) | Ty::Float(_) | Ty::Infer(_) => matches!(rhs.kind, HirExprKind::Match { .. }),
            _ => false,
        };
        let count = Ty::Int(IntTy::U32);
        let expected = match op {
            BinaryOp::Shl | BinaryOp::Shr => Some(&count),
            BinaryOp::Mul if matches!(lhs, Ty::Mat(_)) => None,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div if broadcast => None,
            _ => Some(lhs),
        };
        self.check_expr(rhs, expected)
    }

    fn check_binary_types(&mut self, op: BinaryOp, lhs: &Ty, rhs: &Ty, span: Span) -> Ty {
        let l = self.tctx.resolve(lhs);
        let r = self.tctx.resolve(rhs);
        // Operator traits have already been dispatched by the caller. A
        // matching pair of nominal types alone does not authorize arithmetic.
        if let Ty::Named(id, _) = &l {
            let equality = matches!(op, BinaryOp::Eq | BinaryOp::Ne);
            let is_struct = self.hir.structs.contains_key(id);
            let unsupported = if equality {
                is_struct && !derive::supports_partial_eq(self.hir, &l)
            } else {
                is_struct || self.hir.enums.contains_key(id)
            };
            if unsupported {
                let name = l.display(self.hir);
                let op = op.as_str();
                let help = if equality {
                    "add `@derive(PartialEq)` when all fields support equality, or compare the relevant fields"
                } else {
                    "apply the operator to the relevant fields or define a method for this type"
                };
                self.diagnostics.push(
                    Diagnostic::error(format!("cannot apply `{op}` to type `{name}`"))
                        .with_code("E0302")
                        .with_primary(span, format!("`{name}` does not support `{op}`"))
                        .with_help(help),
                );
                return Ty::Error;
            }
        }
        if matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div) {
            match (&l, &r) {
                (Ty::Vec(elem, width), scalar) | (scalar, Ty::Vec(elem, width))
                    if matches!(scalar, Ty::Int(_) | Ty::Float(_) | Ty::Infer(_)) =>
                {
                    if !self.tctx.unify(&elem.scalar_ty(), scalar) {
                        self.type_mismatch(span, &elem.scalar_ty(), scalar);
                    }
                    return Ty::Vec(*elem, *width);
                }
                _ => {}
            }
        }
        match op {
            BinaryOp::And | BinaryOp::Or => {
                let _ = self.tctx.unify(&l, &Ty::Bool);
                let _ = self.tctx.unify(&r, &Ty::Bool);
                Ty::Bool
            }
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                if matches!(
                    (&l, &r),
                    (Ty::String, Ty::Str) | (Ty::Str, Ty::String) | (Ty::String, Ty::String)
                ) {
                    return Ty::Bool;
                }
                if !self.tctx.unify(&l, &r) {
                    self.type_mismatch(span, &l, &r);
                }
                Ty::Bool
            }
            BinaryOp::Mul if matches!((&l, &r), (Ty::Mat(m), Ty::Vec(VecElem::F32, n)) if m == n) => r,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor => {
                if !self.tctx.unify(&l, &r) {
                    self.type_mismatch(span, &l, &r);
                }
                self.tctx.resolve(&l)
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                // Smaller unsigned integers and usize also lower to MIR U32.
                let count = Ty::Int(IntTy::U32);
                if !matches!(r, Ty::Int(IntTy::U8 | IntTy::U16 | IntTy::Usize))
                    && !self.tctx.unify(&r, &count)
                {
                    self.type_mismatch(span, &count, &r);
                }
                match l {
                    Ty::Int(_) | Ty::Never | Ty::Error => l,
                    Ty::Infer(v) if matches!(v.kind, InferKind::Int | InferKind::General) => l,
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!("cannot shift type `{}`", l.display(self.hir)))
                                .with_code("E0302")
                                .with_primary(span, "expected an integer left operand"),
                        );
                        Ty::Error
                    }
                }
            }
        }
    }

    fn check_field_access(&mut self, base: &HirExpr, field: &str, field_span: Span) -> Ty {
        let base_ty = self.check_expr(base, None);
        let resolved = self.tctx.resolve(&base_ty);
        let (resolved, view_mutability) = match resolved {
            Ty::View(inner) => (self.tctx.resolve(&inner), Some(false)),
            Ty::MutView(inner) => (self.tctx.resolve(&inner), Some(true)),
            other => (other, None),
        };
        match resolved {
            Ty::Named(def_id, type_args) => {
                if let Some(s) = self.hir.structs.get(&def_id) {
                    if let Some(f) = s.fields.iter().find(|f| f.name == field) {
                        let raw = self.lower_hir_type(&f.ty);
                        let field_ty = if type_args.is_empty() {
                            raw
                        } else {
                            subst_ty(&raw, &type_args)
                        };
                        return match view_mutability {
                            Some(is_mut)
                                if !self.tctx.zonk(&field_ty, true).is_copy(self.hir)
                                    && !matches!(
                                        field_ty,
                                        Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::MutView(_)
                                    ) =>
                            {
                                if is_mut {
                                    Ty::MutView(Box::new(field_ty))
                                } else {
                                    Ty::View(Box::new(field_ty))
                                }
                            }
                            _ => field_ty,
                        };
                    }
                    self.diagnostics.push(
                        Diagnostic::error(format!("struct `{}` has no field `{field}`", s.name))
                            .with_code("E0306")
                            .with_primary(field_span, "unknown field"),
                    );
                    return Ty::Error;
                }
                Ty::Error
            }
            Ty::Vec(el, dim) => {
                if let Some(out) = check_swizzle(el, dim, field) {
                    out
                } else {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "invalid vector swizzle `.{field}` on `{}`",
                            Ty::Vec(el, dim).display(self.hir)
                        ))
                        .with_code("E0306")
                        .with_primary(field_span, "invalid component or mixed swizzle set"),
                    );
                    Ty::Error
                }
            }
            Ty::Tuple(elems) => {
                if let Ok(idx) = field.parse::<usize>() {
                    if let Some(t) = elems.get(idx) {
                        return t.clone();
                    }
                }
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "tuple index `.{field}` out of range for tuple of length {}",
                        elems.len()
                    ))
                    .with_code("E0306")
                    .with_primary(field_span, "invalid tuple index"),
                );
                Ty::Error
            }
            Ty::DiffWitness(inner) => match field {
                "tick" => Ty::Int(IntTy::U32),
                "left" | "right" => *inner,
                _ => Ty::Error,
            },
            Ty::StrSpan | Ty::ByteSpan => match field {
                "start" | "len" => Ty::Int(IntTy::U32),
                _ => Ty::Error,
            },
            Ty::StrSpan64 => match field {
                "start" | "len" => Ty::Int(IntTy::U64),
                _ => Ty::Error,
            },
            Ty::ComptimeField => match field {
                "name" | "ty" | "element_ty" | "key_ty" => Ty::Str,
                "index" => Ty::Int(IntTy::Usize),
                "attrs" => Ty::Slice(Box::new(Ty::Str)),
                "is_copy" | "is_struct" | "is_enum" | "is_option" | "is_vector" | "is_array" | "is_map" => Ty::Bool,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("comptime field descriptor has no property `{field}`"))
                            .with_code("E0306")
                            .with_primary(field_span, "expected `name`, `ty`, `element_ty`, `key_ty`, `index`, `attrs`, `is_copy`, `is_struct`, `is_enum`, `is_option`, `is_vector`, `is_array`, or `is_map`"),
                    );
                    Ty::Error
                }
            },
            Ty::ComptimeVariant => match field {
                "name" => Ty::Str,
                "index" => Ty::Int(IntTy::U32),
                "field_count" => Ty::Int(IntTy::Usize),
                "is_struct" | "is_tuple" => Ty::Bool,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("comptime variant descriptor has no property `{field}`"))
                            .with_code("E0306")
                            .with_primary(field_span, "expected `name`, `index`, `field_count`, `is_struct`, or `is_tuple`"),
                    );
                    Ty::Error
                }
            },
            Ty::TableStats => match field {
                "len" | "capacity" | "holes" | "retired_slots" | "growth_count" | "bytes_used" => {
                    Ty::Int(IntTy::Usize)
                }
                _ => Ty::Error,
            },
            Ty::ColumnsView { elem, fields } => {
                if !fields.iter().any(|f| f == field) {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "column `{field}` is not in projected view `columns<{}, {}>`",
                            elem.display(self.hir),
                            fields.join(", ")
                        ))
                        .with_code("E0306")
                        .with_primary(field_span, "column not projected"),
                    );
                    return Ty::Error;
                }
                match self.resolve_struct_field_ty(&elem, field) {
                    Some(fty) => Ty::Slice(Box::new(fty)),
                    None => Ty::Error,
                }
            }
            Ty::TypeRef(inner) => {
                if *inner == Ty::FmtError && field == "BufferTooSmall" {
                    return Ty::FmtError;
                }
                if inner.error_code(field).is_some() {
                    return *inner;
                }
                match inner.as_ref() {
                    Ty::RecvState(elem) if matches!(field, "Empty" | "Closed") => {
                        return Ty::RecvState(elem.clone());
                    }
                    Ty::SendOwnedResult(elem) if field == "Ok" => {
                        return Ty::SendOwnedResult(elem.clone());
                    }
                    Ty::RecvWaitResult(elem) if matches!(field, "Closed" | "TimedOut" | "Cancelled") => {
                        return Ty::RecvWaitResult(elem.clone());
                    }
                    Ty::SendWaitResult(elem) if field == "Ok" => {
                        return Ty::SendWaitResult(elem.clone());
                    }
                    Ty::WaitEvent(elem) if field == "TimeUp" => {
                        return Ty::WaitEvent(elem.clone());
                    }
                    _ => {}
                }
                if let Ty::Named(enum_id, _) = *inner {
                    if let Some(e) = self.hir.enums.get(&enum_id).cloned() {
                        if e.variants.iter().any(|v| v.name == field) {
                            return Ty::Named(enum_id, Vec::new());
                        }
                        self.emit_unknown_variant(&e, field, "", field_span);
                    }
                }
                Ty::Error
            }
            Ty::Capability(cap) => {
                if let Some(spec) = builtin_cap_spec(&cap) {
                    if spec.provider_values.contains(&field) {
                        return Ty::Capability(cap);
                    }
                    if spec.methods.contains(&field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability operation `{cap}.{field}` must be called with `()`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing call parentheses")
                            .with_help(format!("write `{cap}.{field}()`")),
                        );
                        return Ty::Error;
                    }
                    if spec.provider_ctors.contains(&field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability provider `{cap}.{field}` must be called with `(...)`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing provider arguments")
                            .with_help(format!("write `{cap}.{field}(...)`")),
                        );
                        return Ty::Error;
                    }
                    self.emit_unknown_cap_op(
                        &cap,
                        field,
                        spec.methods,
                        spec.provider_values,
                        field_span,
                        true,
                    );
                    return Ty::Error;
                }
                if let Some(cdef) = self.hir.capabilities.get(&cap) {
                    let mut ops: Vec<&str> = cdef.ops.keys().map(String::as_str).collect();
                    ops.sort_unstable();
                    if cdef.ops.contains_key(field) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "capability operation `{cap}.{field}` must be called with `()`"
                            ))
                            .with_code("E0310")
                            .with_primary(field_span, "missing call parentheses")
                            .with_help(format!("write `{cap}.{field}()`")),
                        );
                        return Ty::Error;
                    }
                    self.emit_unknown_cap_op(&cap, field, &ops, &[], field_span, true);
                    return Ty::Error;
                }
                self.emit_unknown_cap_op(&cap, field, &[], &[], field_span, true);
                Ty::Error
            }
            Ty::Error | Ty::Never => Ty::Error,
            other => {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "type `{}` has no field `{field}`",
                        other.display(self.hir)
                    ))
                    .with_code("E0306")
                    .with_primary(field_span, "field not found"),
                );
                Ty::Error
            }
        }
    }

    fn check_call(
        &mut self,
        call_id: HirId,
        callee: &HirExpr,
        type_args: &[HirType],
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        // Allow calling non-consuming `Fn`/`FnMut` closures stored inside a `Vec`/`Array`/`Slice`
        // (`listeners[i](x)`) without copying the closure out of the collection.
        if matches!(callee.kind, HirExprKind::Index { .. }) {
            self.borrowed_place_exprs.insert(callee.id);
        }
        // Check Law of Exclusivity across all call arguments!
        self.check_exclusivity_in_args(args);

        // Built-in free functions & constructors.
        if let HirExprKind::Path {
            res: Resolution::Builtin(sym),
            ..
        } = &callee.kind
        {
            if matches!(sym, BuiltinSym::Dpdx | BuiltinSym::Dpdy | BuiltinSym::Fwidth | BuiltinSym::Discard | BuiltinSym::Fma) {
                return self.check_gpu_builtin(*sym, type_args, args, call_span);
            }
            match sym {
                BuiltinSym::FnSwap | BuiltinSym::FnReplace => {
                    return self.check_exchange(*sym, args, type_args, call_span);
                }
                BuiltinSym::FnEmbed => return self.check_embed_call(args, call_span),
                BuiltinSym::FnSqlCheck => return self.check_sql_check_call(type_args, args, call_span),
                BuiltinSym::FnTasks => {
                    let limit = args.get(1);
                    if let Some(lim_arg) = limit {
                        let lim_ty = self.check_expr(&lim_arg.value, None);
                        let lim_ty = self.tctx.zonk(&lim_ty, true);
                        if !matches!(lim_ty, Ty::Int(_) | Ty::Error) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "`tasks(max: ...)` limit must be an integer, found `{}`",
                                    lim_ty.display(self.hir)
                                ))
                                .with_code("E0424")
                                .with_primary(lim_arg.span, "expected positive integer limit"),
                            );
                        } else if matches!(
                            &lim_arg.value.kind,
                            HirExprKind::Literal(Literal::Int { text, .. })
                                if text.bytes().all(|b| b == b'0' || b == b'_')
                        ) || matches!(
                            &lim_arg.value.kind,
                            HirExprKind::Unary { op: UnaryOp::Neg, .. }
                        ) {
                            self.diagnostics.push(
                                Diagnostic::error("`tasks(max: ...)` limit must be at least 1")
                                    .with_code("E0424")
                                    .with_primary(lim_arg.span, "concurrency limit must be >= 1"),
                            );
                        }
                    }
                    if let Some(a0) = args.first() {
                        if let HirExprKind::Block(b) = &a0.value.kind {
                            return self.check_tasks_scope(b, limit.is_some());
                        }
                    }
                    return Ty::Unit;
                }
                BuiltinSym::FnSpawn => {
                    let allowed = self.in_tasks_scope || self.tasks_allowed_spawns.contains(&call_id);
                    if !allowed {
                        let msg = if self.in_bounded_tasks_scope {
                            "place `spawn { ... }` directly in `tasks(max: N) { ... }` or directly inside its `for` loop"
                        } else {
                            "wrap in `tasks { spawn { ... } }`, or use `tasks(max: N) { for ... { spawn { ... } } }`"
                        };
                        self.diagnostics.push(
                            Diagnostic::error("`spawn { ... }` is only allowed inside a `tasks { ... }` scope (or bounded `tasks(max: N) { for ... { spawn { ... } } }`)")
                                .with_code("E0424")
                                .with_primary(call_span, msg),
                        );
                    }
                    if let Some(a0) = args.first() {
                        let prev = self.in_tasks_scope;
                        let prev_bounded = self.in_bounded_tasks_scope;
                        let prev_allowed = std::mem::take(&mut self.tasks_allowed_spawns);
                        let deferred = if allowed {
                            self.capture_task_inputs(&a0.value)
                        } else {
                            Vec::new()
                        };
                        self.in_tasks_scope = false;
                        self.in_bounded_tasks_scope = false;
                        let outer_body = self.task_body;
                        if let HirExprKind::Closure { body, .. } = &a0.value.kind {
                            self.task_body = Some(body.id);
                        }
                        let _ = self.check_expr(&a0.value, None);
                        self.task_captures.extend(deferred);
                        self.task_body = outer_body;
                        self.in_tasks_scope = prev;
                        self.in_bounded_tasks_scope = prev_bounded;
                        self.tasks_allowed_spawns = prev_allowed;
                    }
                    return Ty::Unit;
                }
                BuiltinSym::FnParFor => {
                    if let Some(a0) = args.first() {
                        return self.check_par_for(&a0.value, call_span);
                    }
                    return Ty::Error;
                }
                _ => {}
            }
            if let Some(ret) = self.check_builtin_call(*sym, args, expected, call_span) {
                return ret;
            }
        }

        // Direct user function call (allows capability checking, named args, defaults, refinements, and mut-mode checks!).
        if let HirExprKind::Path {
            res: Resolution::Def(def_id),
            segments,
        } = &callee.kind
        {
            self.check_extern_def(*def_id, call_span);
            if let Some(sig) = self.fn_sigs.get(def_id).cloned() {
                self.record_call_edge(*def_id);
                self.require_callee_caps(*def_id, &sig.needs, call_span);
                let g_vars: Vec<Ty> = (0..sig.num_generics)
                    .map(|i| {
                        type_args
                            .get(i)
                            .map(|t| self.lower_hir_type(t))
                            .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                    })
                    .collect();
                let fn_name = match segments.as_slice() {
                    [name] => std::borrow::Cow::Borrowed(name.as_str()),
                    _ => std::borrow::Cow::Owned(segments.join(".")),
                };
                if self.is_trusted
                    && self.hir.def(*def_id).is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn)
                {
                    self.check_extern_call_against_sig(call_id, &fn_name, &sig, args, call_span);
                } else {
                    self.check_call_against_sig(&fn_name, &sig, &g_vars, args, false, None, call_span);
                }
                // Record after argument checking so nested calls retain
                // the exact diagnostic order of a clean check.
                if let Some(index) = &mut self.calls {
                    let canonical = self.hir.def(*def_id).expect("resolved function");
                    index.sites.entry(*def_id).or_default().push(call_span, &fn_name, &canonical.name);
                }
                self.verify_trait_bounds(&fn_name, &sig.generic_bounds, &g_vars, call_span);
                let ret = subst_ty(&sig.ret, &g_vars);
                self.reject_t10_in_restricted_fn(&ret, call_span);
                if !g_vars.is_empty() {
                    self.generic_path(call_id, *def_id, call_span, g_vars, segments);
                }
                return ret;
            }
        }

        let callee_ty = self.check_expr(callee, None);
        let resolved_callee = self.tctx.resolve(&callee_ty);
        match resolved_callee {
            Ty::Fn {
                params,
                ret,
                needs,
            } => {
                self.require_capabilities(&needs, call_span);
                if params.len() != args.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "function value expects {} arguments, received {}", params.len(), args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect number of arguments"),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    if arg.label.is_some() {
                        self.diagnostics.push(
                            Diagnostic::error("function-value calls do not accept named argument labels")
                                .with_code("E0309")
                                .with_primary(arg.span, "unexpected argument label"),
                        );
                    }
                    if let Some((pmode, pty)) = params.get(i) {
                        self.check_call_argument(arg, args, *pmode, pty, None);
                    } else {
                        self.check_expr(&arg.value, None);
                    }
                }
                self.record_closure_call_storage(callee, args, call_span);
                *ret
            }
            Ty::Closure { kind, ref params, ref ret } => {
                if kind == crate::ty::ClosureKind::FnOnce {
                    self.mark_moved_if_non_copy(callee, &resolved_callee);
                }
                for (i, arg) in args.iter().enumerate() {
                    let exp_p = params.get(i).map(|(_, t)| t);
                    let got = self.check_expr(&arg.value, exp_p);
                    if let Some((_, pty)) = params.get(i) {
                        if !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
                            self.type_mismatch(arg.span, pty, &got);
                        }
                    }
                }
                self.record_closure_call_storage(callee, args, call_span);
                (**ret).clone()
            }
            Ty::Error => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Ty::Error
            }
            other => {
                let i32_cast = args.len() == 1 && type_args.is_empty() && matches!(
                    &callee.kind,
                    HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::I32), .. }
                );
                let mut diag = Diagnostic::error(format!(
                    "cannot call value of type `{}`",
                    other.display(self.hir)
                ))
                .with_code("E0308")
                .with_primary(callee.span, "not callable");
                for a in args {
                    let arg = self.check_expr(&a.value, None);
                    if i32_cast && matches!(self.tctx.resolve(&arg),
                        Ty::Float(_) | Ty::Infer(crate::ty::InferVar { kind: InferKind::Float, .. })
                    ) {
                        diag = diag.with_help("convert a float to `i32` with `x.trunc_i32()` to truncate toward zero");
                    }
                }
                self.diagnostics.push(diag);
                Ty::Error
            }
        }
    }

    fn check_call_argument(
        &mut self,
        arg: &HirCallArg,
        args: &[HirCallArg],
        pmode: ParamMode,
        pty: &Ty,
        parameter: Option<(&str, &str)>,
    ) {
        if pmode != ParamMode::Take && arg.mode != ArgMode::Take {
            self.borrowed_place_exprs.insert(arg.value.id);
        }
        if pmode == ParamMode::Mut || arg.mode == ArgMode::Mut {
            self.mut_access_exprs.insert(arg.value.id);
        }
        let got = self.check_expr(&arg.value, Some(pty));

        if matches!(self.tctx.resolve(pty), Ty::Slice(_)) {
            let computed = matches!(arg.value.kind, HirExprKind::If { .. } | HirExprKind::Block(_));
            if pmode == ParamMode::Mut && computed {
                self.diagnostics.push(Diagnostic::error("a conditional slice is a shared view")
                    .with_code("E0405").with_primary(arg.span, "cannot borrow this result mutably"));
            } else if pmode == ParamMode::Read && (computed || self.is_shared_view(&arg.value)) {
                for other in args.iter().filter(|a| a.mode == ArgMode::Mut) {
                    if let Some(place) = self.extract_place_path(&other.value) {
                        if self.view_overlaps(&arg.value, &place) {
                            self.diagnostics.push(Diagnostic::error("shared slice overlaps a mutable argument")
                                .with_code("E0404").with_primary(arg.span, "slice may reference this storage")
                                .with_secondary(other.span, "exclusive access here"));
                        }
                    }
                }
            }
        }
        if pmode == ParamMode::Mut {
            if arg.mode != ArgMode::Mut {
                let message = match parameter {
                    Some((fn_name, pname)) => format!(
                        "parameter `{pname}` of `{fn_name}` is `mut`; write `mut` at the call site"
                    ),
                    None => "mutable parameter requires `mut` at call site".to_owned(),
                };
                self.diagnostics.push(
                    Diagnostic::error(message)
                        .with_code("E0406")
                        .with_primary(arg.span, "missing `mut` at call site"),
                );
            }
            // Only an explicit call loan can create a mutable range.
            // Binding a range to a local still creates a shared slice.
            let borrowed = match &arg.value.kind {
                HirExprKind::Index { base, index } if matches!(index.kind, HirExprKind::Range { .. })
                    && matches!(self.tctx.resolve(pty), Ty::Slice(_)) => base.as_ref(),
                HirExprKind::MethodCall { base, method, .. } if method == "project"
                    && matches!(self.tctx.resolve(pty), Ty::ColumnsView { .. }) => base.as_ref(),
                _ => &arg.value,
            };
            if let Some(root) = self.place_root_local(borrowed) {
                let root_ty = self
                    .local_types
                    .get(&root)
                    .map(|t| self.tctx.resolve(t));
                if let Some(linfo) = self.hir.local(root) {
                    let is_read_view = matches!(root_ty, Some(Ty::View(_)));
                    let is_mut_view = matches!(root_ty, Some(Ty::MutView(_)));
                    if is_read_view || self.is_shared_view(borrowed) || (!linfo.is_mut && !is_mut_view) {
                        let msg = if is_read_view {
                            format!("cannot pass read-only view `{}` as `mut`", linfo.name)
                        } else {
                            format!("cannot pass immutable binding `{}` as `mut`", linfo.name)
                        };
                        let mut diag = Diagnostic::error(msg)
                            .with_code("E0405")
                            .with_primary(arg.span, "binding is not mutable");
                        if !is_read_view && !linfo.is_mut && !is_mut_view {
                            diag = diag.with_help(format!(
                                "bind a mutable copy (e.g. `let mut {0}_mut = {0}`) or declare `{0}` as `mut`",
                                linfo.name
                            ));
                        }
                        self.diagnostics.push(diag);
                    }
                }
                let proj = self.expr_projected_fields(&arg.value);
                self.invalidate_place_views(root, borrowed, proj.as_deref(), arg.span);
            } else if borrowed.id != arg.value.id {
                self.diagnostics.push(Diagnostic::error("mutable range requires writable backing storage")
                    .with_code("E0405").with_primary(arg.span, "expected a mutable array or slice"));
            }
        }
        if arg.mode == ArgMode::Take || pmode == ParamMode::Take {
            self.mark_moved_if_non_copy(&arg.value, &got);
        }
        let box_auto_deref = pmode != ParamMode::Take
            && matches!(self.tctx.resolve(&got), Ty::Box(_))
            && !matches!(self.tctx.resolve(pty), Ty::Box(_));
        if !box_auto_deref && !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
            self.type_mismatch(arg.span, pty, &got);
        } else if box_auto_deref {
            if let Ty::Box(inner) = self.tctx.resolve(&got) {
                if !self.tctx.unify_coerce(&inner, pty) {
                    self.type_mismatch(arg.span, pty, &got);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_call_against_sig(
        &mut self,
        fn_name: &str,
        sig: &FnSigInfo,
        g_vars: &[Ty],
        args: &[HirCallArg],
        skip_self: bool,
        receiver: Option<&HirExpr>,
        call_span: Span,
    ) {
        let params = if skip_self && !sig.params.is_empty() {
            &sig.params[1..]
        } else {
            &sig.params[..]
        };

        let mut pos_idx = 0usize;
        let mut satisfied = vec![false; params.len()];
        for arg in args {
            let slot = if let Some(ref label) = arg.label {
                params.iter().position(|(n, _, _, _, _)| n == label)
            } else {
                let s = pos_idx;
                pos_idx += 1;
                Some(s)
            };
            let Some(idx) = slot.filter(|&i| i < params.len()) else {
                let _ = self.check_expr(&arg.value, None);
                self.diagnostics.push(
                    Diagnostic::error(format!("unexpected argument passed to `{fn_name}`"))
                        .with_code("E0309")
                        .with_primary(arg.span, "no matching parameter"),
                );
                continue;
            };
            if satisfied[idx] {
                self.diagnostics.push(
                    Diagnostic::error(format!("parameter `{}` of `{fn_name}` was supplied more than once", params[idx].0))
                        .with_code("E0309")
                        .with_primary(arg.span, "duplicate call argument"),
                );
            }
            satisfied[idx] = true;
            let (ref pname, pmode, ref raw_pty, _, ref pref) = params[idx];
            let pty = subst_ty(raw_pty, g_vars);
            self.check_call_argument(arg, args, pmode, &pty, Some((fn_name, pname)));
            if let Some(pred) = pref {
                self.check_literal_refinement(pred, &arg.value, pname);
            }
        }
        for (i, (pname, _, _, has_default, _)) in params.iter().enumerate() {
            if !satisfied[i] && !*has_default {
                self.diagnostics.push(missing_argument(fn_name, pname, call_span));
            }
        }
        let effects = views::signature_storage_effects(
            self.hir,
            sig,
            skip_self,
            receiver,
            args,
            &self.expr_types,
        );
        for effect in effects {
            let dest = match effect.target {
                views::StorageValueRef::Receiver => receiver,
                views::StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
            };
            let Some(dest) = dest else { continue };
            for source in effect.sources {
                let src = match source {
                    views::StorageValueRef::Receiver => receiver,
                    views::StorageValueRef::Arg(i) => args.get(i).map(|a| &a.value),
                };
                if let Some(src) = src {
                    self.record_stored_view_into(dest, src, call_span);
                }
            }
        }
    }

    fn check_exchange(
        &mut self,
        sym: BuiltinSym,
        args: &[HirCallArg],
        type_args: &[HirType],
        span: Span,
    ) -> Ty {
        let replace = sym == BuiltinSym::FnReplace;
        let usage = if replace { "replace(mut place, take value)" } else { "swap(mut left, mut right)" };
        if args.len() != 2 || !type_args.is_empty() || args.iter().any(|a| a.label.is_some()) {
            self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                .with_code("E0309").with_primary(span, "use two positional arguments"));
            return Ty::Error;
        }
        let mut ty = self.tctx.fresh(InferKind::General);
        for (index, arg) in args.iter().enumerate() {
            let mode = if replace && index == 1 { ParamMode::Take } else { ParamMode::Mut };
            if mode == ParamMode::Mut {
                // Dynamic collection access has its own removal/swap APIs.
                // Only stable addresses are valid across evaluation of the RHS.
                let stable = self.extract_place_path(&arg.value).is_some_and(|p|
                    p.projs.iter().all(|projection| matches!(projection, PlaceProj::Field(_))));
                if !stable {
                    self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                        .with_code("E0405").with_primary(arg.span, "use a mutable variable or field"));
                }
            } else if arg.mode != ArgMode::Take {
                self.diagnostics.push(Diagnostic::error(format!("expected `{usage}`"))
                    .with_code("E0406").with_primary(arg.span, "write `take` before the replacement"));
            }
            let prior = self.diagnostics.len();
            self.check_call_argument(arg, args, mode, &ty, None);
            if let Some(actual) = self.expr_types.get(&arg.value.id).cloned() {
                if index == 0 {
                    ty = self.tctx.resolve(&actual);
                } else if self.diagnostics.len() == prior && !self.tctx.unify(&ty, &actual) {
                    // Ordinary calls permit coercions. An exchange requires identical storage.
                    self.type_mismatch(arg.span, &ty, &actual);
                }
            }
        }
        if replace { ty } else { Ty::Unit }
    }

    fn check_builtin_call(
        &mut self,
        sym: BuiltinSym,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        span: Span,
    ) -> Option<Ty> {
        if let Some(Ty::Vec(elem, width)) = Ty::from_builtin(sym, vec![]) {
            let component = elem.scalar_ty();
            let mut lanes = 0;
            for arg in args {
                let got = self.check_expr(&arg.value, None);
                match self.tctx.resolve(&got) {
                    Ty::Vec(e, n) => {
                        if e != elem {
                            self.type_mismatch(arg.span, &component, &e.scalar_ty());
                        }
                        lanes += usize::from(n);
                    }
                    _ => {
                        if !self.tctx.unify(&component, &got) {
                            self.type_mismatch(arg.span, &component, &got);
                        }
                        lanes += 1;
                    }
                }
            }
            if lanes != 1 && lanes != usize::from(width) {
                self.diagnostics.push(Diagnostic::error(format!("expected one scalar or {width} components, found {lanes}"))
                    .with_code("E0309").with_primary(span, "incorrect vector width"));
            }
            return Some(Ty::Vec(elem, width));
        }
        match sym {
            BuiltinSym::FnReflect => {
                if args.len() != 2 {
                    self.diagnostics.push(Diagnostic::error("reflect expects two floating-point vectors")
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                    return Some(Ty::Error);
                }
                let incident = self.check_expr(&args[0].value, None);
                let normal = self.check_expr(&args[1].value, Some(&incident));
                if !matches!(self.tctx.resolve(&incident), Ty::Vec(VecElem::F32, _))
                    || !self.tctx.unify(&incident, &normal) {
                    self.diagnostics.push(Diagnostic::error("reflect expects matching floating-point vectors")
                        .with_code("E0301").with_primary(span, "expected two vec2, vec3 or vec4 values"));
                }
                Some(incident)
            }
            BuiltinSym::FnRefract => {
                if args.len() != 3 {
                    self.diagnostics.push(Diagnostic::error("refract expects (incident, normal, eta)")
                        .with_code("E0309").with_primary(span, "expected 3 arguments"));
                    return Some(Ty::Error);
                }
                let incident = self.check_expr(&args[0].value, None);
                let normal = self.check_expr(&args[1].value, Some(&incident));
                let eta = self.check_expr(&args[2].value, Some(&Ty::Float(FloatTy::F32)));
                if !matches!(self.tctx.resolve(&incident), Ty::Vec(VecElem::F32, _))
                    || !self.tctx.unify(&incident, &normal)
                {
                    self.diagnostics.push(Diagnostic::error("refract expects matching floating-point vectors")
                        .with_code("E0301").with_primary(span, "expected two vec2, vec3 or vec4 values"));
                }
                if !self.tctx.unify(&eta, &Ty::Float(FloatTy::F32)) {
                    self.type_mismatch(args[2].span, &Ty::Float(FloatTy::F32), &eta);
                }
                Some(incident)
            }
            BuiltinSym::FnNormalize | BuiltinSym::FnLength => {
                let name = if sym == BuiltinSym::FnLength { "length" } else { "normalize" };
                let ty = args.first().map(|a| self.check_expr(&a.value, None)).unwrap_or(Ty::Error);
                if args.len() != 1 || !matches!(self.tctx.resolve(&ty), Ty::Vec(VecElem::F32, _)) {
                    let mut diag = Diagnostic::error(format!("{name} expects a single floating-point vector"))
                        .with_code("E0309")
                        .with_primary(span, "expected vec2, vec3 or vec4");
                    if sym == BuiltinSym::FnLength {
                        diag = diag.with_help("for a collection, slice, or text length, use `.len()`");
                    }
                    self.diagnostics.push(diag);
                    return Some(Ty::Error);
                }
                Some(if sym == BuiltinSym::FnLength { Ty::Float(FloatTy::F32) } else { ty })
            }
            BuiltinSym::FnDistance => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("distance expects two floating-point vectors")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let a = self.check_expr(&args[0].value, None);
                let b = self.check_expr(&args[1].value, Some(&a));
                if !matches!(self.tctx.resolve(&a), Ty::Vec(VecElem::F32, _) | Ty::Error)
                    || !self.tctx.unify(&a, &b)
                {
                    self.diagnostics.push(
                        Diagnostic::error("distance expects two matching floating-point vectors")
                            .with_code("E0301")
                            .with_primary(span, "expected two matching vec2, vec3 or vec4 values"),
                    );
                }
                Some(Ty::Float(FloatTy::F32))
            }
            BuiltinSym::Some => {
                let inner_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Option(t) => Some(*t),
                    _ => None,
                });
                let inner = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, inner_exp.as_ref());
                        if let Some(exp) = &inner_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Option(Box::new(inner)))
            }
            BuiltinSym::Ok => {
                let ok_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Result(t, _) => Some(*t),
                    _ => None,
                });
                let ok = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, ok_exp.as_ref());
                        if let Some(exp) = &ok_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                let err = expected
                    .and_then(|e| match self.tctx.resolve(e) {
                        Ty::Result(_, er) => Some(*er),
                        _ => None,
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Result(Box::new(ok), Box::new(err)))
            }
            BuiltinSym::Err => {
                let err_exp = expected.and_then(|e| match self.tctx.resolve(e) {
                    Ty::Result(_, er) => Some(*er),
                    _ => None,
                });
                let err = args
                    .first()
                    .map(|a| {
                        let got = self.check_expr(&a.value, err_exp.as_ref());
                        if let Some(exp) = &err_exp {
                            if matches!(self.tctx.resolve(exp), Ty::View(_) | Ty::MutView(_) | Ty::Str | Ty::Slice(_))
                                && self.tctx.unify_coerce(&got, exp)
                            {
                                return exp.clone();
                            }
                        }
                        self.record_move(&a.value, &got);
                        got
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                let ok = expected
                    .and_then(|e| match self.tctx.resolve(e) {
                        Ty::Result(o, _) => Some(*o),
                        _ => None,
                    })
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
                Some(Ty::Result(Box::new(ok), Box::new(err)))
            }
            BuiltinSym::FnMin | BuiltinSym::FnMax | BuiltinSym::FnClamp | BuiltinSym::FnLerp => {
                let arity = if matches!(sym, BuiltinSym::FnMin | BuiltinSym::FnMax) { 2 } else { 3 };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("expected {arity} operands"))
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let first_ty = args.first().map(|a| self.check_expr(&a.value, None)).unwrap_or(Ty::Error);
                let first = self.tctx.resolve(&first_ty);
                let lerp = sym == BuiltinSym::FnLerp;
                let valid = match self.tctx.zonk(&first, true) {
                    Ty::Float(_) | Ty::Vec(VecElem::F32, _) | Ty::Error => true,
                    Ty::Int(_) | Ty::Vec(..) => !lerp,
                    _ => false,
                };
                if !valid {
                    self.diagnostics.push(Diagnostic::error("invalid math operand")
                        .with_code("E0301").with_primary(span, if lerp { "expected floating-point values" } else { "expected numeric values" }));
                }
                for (i, a) in args.iter().enumerate().skip(1) {
                    let got = self.check_expr(&a.value, Some(&first_ty));
                    let scalar_weight = i == 2 && lerp && matches!(first, Ty::Vec(..))
                        && !matches!(self.tctx.resolve(&got), Ty::Vec(..));
                    let want = if scalar_weight { &Ty::Float(FloatTy::F32) } else { &first_ty };
                    if !self.tctx.unify(&got, want) {
                        self.type_mismatch(a.span, want, &got);
                    }
                }
                Some(first_ty)
            }
            BuiltinSym::FnDivRn | BuiltinSym::FnPow | BuiltinSym::FnExp | BuiltinSym::FnExp2 | BuiltinSym::FnLog | BuiltinSym::FnLog2 | BuiltinSym::FnTan
            | BuiltinSym::FnSqrt | BuiltinSym::FnFloor | BuiltinSym::FnCeil | BuiltinSym::FnRound
            | BuiltinSym::FnSin | BuiltinSym::FnCos | BuiltinSym::FnAsin | BuiltinSym::FnAcos | BuiltinSym::FnAtan | BuiltinSym::FnSign | BuiltinSym::FnFract
            | BuiltinSym::FnAtan2 | BuiltinSym::FnHypot | BuiltinSym::FnSmoothstep | BuiltinSym::FnStep => {
                let (name, arity) = match sym {
                    BuiltinSym::FnDivRn => ("div_rn", 2),
                    BuiltinSym::FnPow => ("pow", 2),
                    BuiltinSym::FnExp => ("exp", 1),
                    BuiltinSym::FnExp2 => ("exp2", 1),
                    BuiltinSym::FnLog => ("log", 1),
                    BuiltinSym::FnLog2 => ("log2", 1),
                    BuiltinSym::FnTan => ("tan", 1),
                    BuiltinSym::FnSqrt => ("sqrt", 1),
                    BuiltinSym::FnCeil => ("ceil", 1),
                    BuiltinSym::FnFloor => ("floor", 1),
                    BuiltinSym::FnFract => ("fract", 1),
                    BuiltinSym::FnRound => ("round", 1),
                    BuiltinSym::FnSin => ("sin", 1),
                    BuiltinSym::FnCos => ("cos", 1),
                    BuiltinSym::FnAsin => ("asin", 1),
                    BuiltinSym::FnAcos => ("acos", 1),
                    BuiltinSym::FnAtan => ("atan", 1),
                    BuiltinSym::FnSign => ("sign", 1),
                    BuiltinSym::FnAtan2 => ("atan2", 2),
                    BuiltinSym::FnHypot => ("hypot", 2),
                    BuiltinSym::FnSmoothstep => ("smoothstep", 3),
                    _ => ("step", 2),
                };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("{name} expects {arity} floating-point operands"))
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let mut ty = self.tctx.fresh(InferKind::Float);
                for (index, a) in args.iter().enumerate() {
                    let got = self.check_expr(&a.value, Some(&ty));
                    // GPU built-ins also accept matching vector arguments.
                    if index == 0 && matches!(self.tctx.resolve(&got), Ty::Vec(VecElem::F32, _)) {
                        ty = got;
                    } else if !self.tctx.unify(&got, &ty) {
                        self.type_mismatch(a.span, &ty, &got);
                    }
                }
                Some(ty)
            }
            BuiltinSym::FnAbs => {
                if args.len() != 1 {
                    self.diagnostics.push(Diagnostic::error("abs expects one operand")
                        .with_code("E0309").with_primary(span, "incorrect argument count"));
                }
                let ty = args.first().map(|a| self.check_expr(&a.value, expected)).unwrap_or(Ty::Error);
                if !matches!(self.tctx.resolve(&ty), Ty::Int(_) | Ty::Float(_) | Ty::Vec(..) | Ty::Infer(_) | Ty::Error) {
                    self.diagnostics.push(Diagnostic::error("type mismatch in abs")
                        .with_code("E0301").with_primary(span, "expected a numeric operand"));
                }
                Some(ty)
            }
            BuiltinSym::FnDot => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("dot expects two floating-point vectors")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let a = self.check_expr(&args[0].value, None);
                let b = self.check_expr(&args[1].value, Some(&a));
                if !matches!(self.tctx.resolve(&a), Ty::Vec(VecElem::F32, _) | Ty::Error)
                    || !self.tctx.unify(&a, &b)
                {
                    self.diagnostics.push(
                        Diagnostic::error("dot expects matching floating-point vectors")
                            .with_code("E0301")
                            .with_primary(span, "expected two vec2, vec3 or vec4 values"),
                    );
                }
                Some(Ty::Float(FloatTy::F32))
            }
            BuiltinSym::FnCross => {
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("cross expects two vec3 operands")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let vec3 = Ty::Vec(VecElem::F32, 3);
                for a in args {
                    let got = self.check_expr(&a.value, Some(&vec3));
                    if !self.tctx.unify(&got, &vec3) {
                        self.type_mismatch(a.span, &vec3, &got);
                    }
                }
                Some(vec3)
            }
            BuiltinSym::FnSimulate => {
                let w_ty = args
                    .first()
                    .map(|a| self.check_expr(&a.value, None))
                    .unwrap_or(Ty::Error);
                let i_ty = if let Some(tape_arg) = args.get(1) {
                    let tt = self.check_expr(&tape_arg.value, None);
                    match self.tctx.resolve(&tt) {
                        Ty::Tape(i) => *i,
                        _ => self.tctx.fresh(InferKind::General),
                    }
                } else {
                    self.tctx.fresh(InferKind::General)
                };
                for a in args.iter().skip(2) {
                    let _ = self.check_expr(&a.value, None);
                }
                let _ = span;
                Some(Ty::Run(Box::new(w_ty), Box::new(i_ty)))
            }
            BuiltinSym::FnPrint | BuiltinSym::FnPrintln => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("@gpu code cannot perform host I/O (`print`/`println`)")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "forbidden host I/O inside `@gpu` function"),
                    );
                }
                let is_println = sym == BuiltinSym::FnPrintln;
                let max_args = 1usize;
                let min_args = usize::from(!is_println);
                if args.len() < min_args || args.len() > max_args {
                    let msg = if is_println {
                        "println expects 0 or 1 argument".to_owned()
                    } else {
                        "print expects 1 argument".to_owned()
                    };
                    self.diagnostics.push(
                        Diagnostic::error(msg)
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                }
                for a in args {
                    self.borrowed_place_exprs.insert(a.value.id);
                    let got = self.check_expr(&a.value, None);
                    self.check_output(&got, a.span, "print");
                }
                Some(Ty::Unit)
            }
            BuiltinSym::FnDbg => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("@gpu code cannot perform host I/O (`dbg`)")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "forbidden host I/O inside `@gpu` function"),
                    );
                }
                if args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("dbg expects 1 argument")
                            .with_code("E0309")
                            .with_primary(span, "incorrect argument count"),
                    );
                    return Some(Ty::Error);
                }
                let val = self.check_expr(&args[0].value, expected);
                self.check_output(&val, args[0].span, "print");
                Some(val)
            }
            BuiltinSym::FnFmtInto => {
                if self.current_gpu_stage.is_some() {
                    self.diagnostics.push(
                        Diagnostic::error("fmt_into is not supported inside `@gpu` functions")
                            .with_code("E_GPU_EFFECT")
                            .with_primary(span, "unsupported inside `@gpu`"),
                    );
                }
                if args.len() != 2 {
                    self.diagnostics.push(
                        Diagnostic::error("fmt_into expects (mut buf: [u8], format_string)")
                            .with_code("E0309")
                            .with_primary(span, "expected 2 arguments"),
                    );
                    return Some(Ty::Result(Box::new(Ty::Str), Box::new(Ty::FmtError)));
                }
                let buf_exp = Ty::Slice(Box::new(Ty::Int(IntTy::U8)));
                let buf_ty = self.check_expr(&args[0].value, None);
                if !self.tctx.unify_coerce(&buf_ty, &buf_exp) {
                    self.type_mismatch(args[0].span, &buf_exp, &buf_ty);
                }
                self.mut_access_exprs.insert(args[0].value.id);
                if let HirExprKind::FormatString { parts } = &args[1].value.kind {
                    for p in parts {
                        if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                            self.borrowed_place_exprs.insert(inner.id);
                            let got = self.check_expr(inner, None);
                            self.check_output(&got, inner.span, "format");
                        }
                    }
                    self.expr_types.insert(args[1].value.id, Ty::Str);
                } else {
                    let ft = self.check_expr(&args[1].value, Some(&Ty::Str));
                    if !self.tctx.unify_coerce(&ft, &Ty::Str) {
                        self.type_mismatch(args[1].span, &Ty::Str, &ft);
                    }
                }
                Some(Ty::Result(Box::new(Ty::Str), Box::new(Ty::FmtError)))
            }
            BuiltinSym::FnReplay | BuiltinSym::FnLoadTape => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(
                    Box::new(self.tctx.fresh(InferKind::General)),
                    Box::new(Ty::HistoryError),
                ))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_method_call(
        &mut self,
        call_id: HirId,
        base: &HirExpr,
        method: &str,
        method_span: Span,
        type_args: &[HirType],
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Ty {
        // Check Law of Exclusivity across call args (and check mutable iteration structural mutation!).
        if method != "project" {
            self.check_exclusivity_in_args(args);
        }
        self.check_mut_iter_structural_op(base, method, method_span);

        let base_ty = self.check_expr(base, None);
        let resolved = self.tctx.resolve(&base_ty);

        if let Ty::Secret(ref inner) = resolved {
            if method == "expose_secret" && args.is_empty() {
                return inner.as_ref().clone();
            }
        }
        if method == "clone" && args.is_empty() && type_args.is_empty() {
            if let Some(ret) = self.derived_clone(&resolved, call_span) {
                return ret;
            }
        }
        if let Some(ret) = self.check_t12_instance_method(&resolved, method, args, call_span) {
            return ret;
        }
        if let Ty::BuiltinHandle(hk) = resolved {
            return self.check_builtin_handle_method(base, hk, method, args, call_span);
        }
        if let Ty::Box(ref inner) = resolved {
            if method == "get" && args.is_empty() {
                if inner.is_copy(self.hir) {
                    return inner.as_ref().clone();
                }
                return Ty::View(inner.clone());
            }
        }
        if let Ty::Shared(ref inner) = resolved {
            match method {
                "clone" if args.is_empty() => {
                    self.reject_t10_in_restricted_fn(&resolved, call_span);
                    return resolved.clone();
                }
                "get" if args.is_empty() => return inner.as_ref().clone(),
                "ref_count" if args.is_empty() => return Ty::Int(IntTy::U64),
                _ => {}
            }
        }
        if let Ty::DynTrait(tid) | Ty::BoxDyn(tid) = resolved {
            let is_box = matches!(resolved, Ty::BoxDyn(_));
            let ret = self.check_dyn_trait_method(base, tid, is_box, method, args, call_span);
            self.reject_t10_in_restricted_fn(&ret, call_span);
            return ret;
        }
        if let Ty::Iter(ref elem) = resolved {
            if let Some(res) = self.check_iter_method(elem, method, args, expected, call_span) {
                return res;
            }
        }
        if method == "iter" && args.is_empty() {
            let inner = match &resolved {
                Ty::View(t) | Ty::MutView(t) => t.as_ref(),
                other => other,
            };
            if let Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) = inner {
                return Ty::Iter(elem.clone());
            }
        }

        if let Ty::GpuResource(kind) = resolved {
            return self.check_gpu_method(kind, method, type_args, args, call_span);
        }

        if let Ty::ComptimeProj = resolved {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::ComptimeProj;
        }
        if resolved == Ty::ComptimeVariant && type_args.is_empty() {
            if let HirExprKind::Path { res: Resolution::Local(lid), .. } = &base.kind {
                if let Some(target) = self.reflected_types.get(lid).cloned() {
                    if method == "matches" && args.len() == 1 && args[0].mode == ArgMode::Normal {
                        let val = &args[0].value;
                        self.borrowed_place_exprs.insert(val.id);
                        let ty = self.check_expr(val, Some(&target));
                        if !self.tctx.unify(&ty, &target) {
                            self.type_mismatch(val.span, &target, &ty);
                        }
                        return Ty::Bool;
                    }
                    if matches!(method, "make_unit" | "make_default") && args.is_empty() {
                        return Ty::Option(Box::new(target));
                    }
                }
            }
        }
        if resolved == Ty::ComptimeField && method == "make_default" {
            if !args.is_empty() || type_args.len() != 1 {
                self.diagnostics.push(
                    Diagnostic::error("`make_default` on a comptime field expects one type argument and no runtime arguments (e.g. `f.make_default.<T>()`)")
                        .with_code("E0309")
                        .with_primary(call_span, "expected `.make_default.<T>()`"),
                );
                return Ty::Error;
            }
            let target = self.lower_hir_type(&type_args[0]);
            return Ty::Option(Box::new(target));
        }
        if let Ty::ComptimeField | Ty::ComptimeVariant = resolved {
            if method == "has_attr" && args.len() == 1 {
                let at = self.check_expr(&args[0].value, Some(&Ty::Str));
                if !self.tctx.unify_coerce(&at, &Ty::Str) {
                    self.type_mismatch(args[0].span, &Ty::Str, &at);
                }
                return Ty::Bool;
            }
        }
        if method == "parse"
            && (matches!(resolved, Ty::Str | Ty::String)
                || matches!(&resolved, Ty::View(inner) | Ty::MutView(inner) if matches!(inner.as_ref(), Ty::Str | Ty::String)))
        {
                if !args.is_empty() || type_args.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error("`parse` expects one type argument and no runtime arguments (e.g. `s.parse.<i32>()`)")
                            .with_code("E0309")
                            .with_primary(call_span, "expected `.parse.<T>()`"),
                    );
                    return Ty::Result(Box::new(Ty::Error), Box::new(Ty::FmtError));
                }
                let out_ty = self.lower_hir_type(&type_args[0]);
                return Ty::Result(Box::new(out_ty), Box::new(Ty::FmtError));
        }
        if let Some(result) = self.collection_method(base, &resolved, method, args, call_span) {
            return result;
        }
        if let Some(result) = self.columns_or_table_conv_method(base, &resolved, method, args, call_span) {
            return result;
        }

        if let Ty::Array(elem, _) | Ty::Slice(elem) = &resolved {
            let writes = matches!(method, "fill" | "copy_from" | "swap" | "split_at_mut" | "as_mut_slice");
            if writes || matches!(method, "get" | "split_at" | "as_slice") {
                let arity = match method {
                    "as_slice" | "as_mut_slice" => 0,
                    "swap" => 2,
                    _ => 1,
                };
                if args.len() != arity {
                    self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} argument(s)"))
                        .with_code("E0304").with_primary(call_span, "wrong number of arguments"));
                    return Ty::Error;
                }
                if writes {
                    if let Some(owner) = self.place_root_local(base).filter(|id|
                        !self.is_shared_view(base) && self.hir.local(*id).is_some_and(|l| l.is_mut)
                    ) {
                        self.mut_access_exprs.insert(base.id);
                        if method == "copy_from" && self.view_owners(&args[0].value).contains(&owner) {
                            self.diagnostics.push(Diagnostic::error("copy source overlaps destination")
                                .with_code("E0404").with_primary(call_span, "overlapping slice copy")
                                .with_help("use split_at_mut for disjoint views"));
                        }
                        self.invalidate_place_views(owner, base, None, call_span);
                    } else {
                        self.diagnostics.push(Diagnostic::error(format!("{method} requires mutable storage"))
                            .with_code("E0405").with_primary(base.span, "cannot borrow this buffer mutably")
                            .with_help("supply a mutable buffer or use a read-only operation"));
                    }
                }
                if matches!(method, "get" | "fill" | "copy_from" | "swap") {
                    let element = self.tctx.zonk(elem, true);
                    if !self.copy_proven(&element) {
                        self.diagnostics.push(Diagnostic::error(format!("{method} requires Copy elements"))
                            .with_code("E0401").with_primary(base.span, "cannot duplicate owned storage"));
                    }
                }
                let expected = match method {
                    "fill" => *elem.clone(),
                    "copy_from" => Ty::Slice(elem.clone()),
                    _ => Ty::Int(IntTy::Usize),
                };
                for arg in args {
                    let got = self.check_expr(&arg.value, Some(&expected));
                    if !self.tctx.unify_coerce(&got, &expected) {
                        self.type_mismatch(arg.span, &expected, &got);
                    }
                }
                return match method {
                    "get" => Ty::Option(elem.clone()),
                    "as_slice" | "as_mut_slice" => Ty::Slice(elem.clone()),
                    "split_at" | "split_at_mut" => Ty::Option(Box::new(Ty::Tuple(vec![Ty::Slice(elem.clone()); 2]))),
                    _ => Ty::Unit,
                };
            }
        }

        // Capability calls: `Clock.delta_secs()`, `Input.held(.Space)`, `Gpu.draw_instanced(...)`, etc.
        if let Ty::Capability(cap_name) = &resolved {
            return self.check_capability_call(cap_name, method, args, call_span);
        }

        // Static associated calls on TypeRef (`Arena.new(...)`, `table.<Particle>.with_capacity(...)`, `Tape.generate(...)`, `mat4.identity()`).
        if let Ty::TypeRef(inner) = resolved {
            if matches!(inner.as_ref(), Ty::Secret(_)) && method == "new" && args.len() == 1 {
                let vt = self.check_expr(&args[0].value, None);
                let rv = self.tctx.zonk(&vt, true);
                self.mark_moved_if_non_copy(&args[0].value, &rv);
                return Ty::Secret(Box::new(rv));
            }
            if let Some(ret) = self.check_t12_static_method(&inner, method, args, expected, call_span) {
                return ret;
            }
            if let Some(ret) = self.check_builtin_enum_ctor(&inner, method, args, expected, call_span) {
                return ret;
            }
            if let Some((sym, recv_args)) = crate::ty::builtin_method_owner(&inner) {
                if let Some(&mid) = self
                    .hir
                    .builtin_inherent_methods
                    .get(&(sym, method.to_owned()))
                {
                    if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                        if !sig.params.first().is_some_and(|p| p.0 == "self") {
                            self.record_call_edge(mid);
                            self.require_capabilities(&sig.needs, call_span);
                            let mut g_vars: Vec<Ty> = Vec::with_capacity(sig.num_generics);
                            for i in 0..sig.impl_generics_count {
                                g_vars.push(
                                    recv_args
                                        .get(i)
                                        .cloned()
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
                                );
                            }
                            for i in sig.impl_generics_count..sig.num_generics {
                                let m_idx = i - sig.impl_generics_count;
                                g_vars.push(
                                    type_args
                                        .get(m_idx)
                                        .map(|t| self.lower_hir_type(t))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
                                );
                            }
                            self.check_call_against_sig(method, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                }
            }
            match (*inner, method) {
                (Ty::SockAddr, "loopback") if args.len() == 1 => {
                    let got = self.check_expr(&args[0].value, Some(&Ty::Int(IntTy::U32)));
                    if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U32)) {
                        self.type_mismatch(args[0].span, &Ty::Int(IntTy::U32), &got);
                    }
                    return Ty::SockAddr;
                }
                (Ty::SockAddr, "new") if args.len() == 2 => {
                    for a in args {
                        let got = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                        if !self.tctx.unify_coerce(&got, &Ty::Int(IntTy::U32)) {
                            self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &got);
                        }
                    }
                    return Ty::SockAddr;
                }
                (Ty::Table(elem), "new" | "with_capacity") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                    }
                    if self.tctx.resolve(&elem) == Ty::Error {
                        if let Some(Ty::Table(exp_elem)) = expected.map(|t| self.tctx.resolve(t)) {
                            return Ty::Table(exp_elem);
                        }
                    }
                    return Ty::Table(elem);
                }
                (Ty::Columns(elem), "new" | "with_capacity") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                    }
                    if self.tctx.resolve(&elem) == Ty::Error {
                        if let Some(Ty::Columns(exp_elem)) = expected.map(|t| self.tctx.resolve(t)) {
                            return Ty::Columns(exp_elem);
                        }
                    }
                    return Ty::Columns(elem);
                }
                (Ty::Shared(_), "new") if args.len() == 1 => {
                    let val_ty = self.check_expr(&args[0].value, None);
                    let resolved_v = self.tctx.zonk(&val_ty, true);
                    if let Some(bad) = t10::contains_interior_mutability(self.hir, &resolved_v) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "`Shared<T>` cannot contain interior mutability ({bad})"
                            ))
                            .with_code("E0330")
                            .with_primary(args[0].span, "cycles are prevented by forbidding interior mutability in Shared<T>"),
                        );
                    }
                    self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                    let out = Ty::Shared(Box::new(resolved_v));
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                (Ty::BoxDyn(raw_tid), "new") if args.len() == 1 => {
                    let val_ty = self.check_expr(&args[0].value, None);
                    let resolved_v = self.tctx.zonk(&val_ty, true);
                    let target_tid = if raw_tid == BOX_CONSTRUCTOR {
                        match expected.map(|e| self.tctx.resolve(e)) {
                            Some(Ty::BoxDyn(tid)) => tid,
                            Some(Ty::Box(exp_inner)) => {
                                if !self.tctx.unify_coerce(&resolved_v, &exp_inner) {
                                    self.type_mismatch(args[0].span, &exp_inner, &resolved_v);
                                }
                                self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                                return Ty::Box(Box::new(self.tctx.zonk(&exp_inner, true)));
                            }
                            _ => {
                                self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                                return Ty::Box(Box::new(resolved_v));
                            }
                        }
                    } else {
                        raw_tid
                    };
                    if !t10::implements_trait(self.hir, &resolved_v, target_tid)
                        && resolved_v != Ty::Error
                    {
                        let tname = self.hir.traits.get(&target_tid).map_or("?", |t| t.name.as_str());
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "type `{}` does not implement trait `{tname}`",
                                resolved_v.display(self.hir)
                            ))
                            .with_code("E0311")
                            .with_primary(args[0].span, format!("expected an implementor of `{tname}`")),
                        );
                    }
                    self.mark_moved_if_non_copy(&args[0].value, &resolved_v);
                    let out = Ty::BoxDyn(target_tid);
                    self.reject_t10_in_restricted_fn(&out, call_span);
                    return out;
                }
                (Ty::Tape(_), "generate") => {
                    let i_ty = self.tctx.fresh(InferKind::General);
                    if let Some(len_arg) = args.first() {
                        let _ = self.check_expr(&len_arg.value, Some(&Ty::Int(IntTy::U32)));
                    }
                    if let Some(cb) = args.get(1) {
                        let exp_cb = Ty::Fn {
                            params: vec![(ParamMode::Read, Ty::Int(IntTy::U32))],
                            ret: Box::new(i_ty.clone()),
                            needs: Vec::new(),
                        };
                        let ct = self.check_expr(&cb.value, Some(&exp_cb));
                        let _ = self.tctx.unify(&ct, &exp_cb);
                    }
                    return Ty::Tape(Box::new(i_ty));
                }
                (Ty::Mat(n), "identity" | "from_cols") => {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Mat(n);
                }
                (Ty::Int(ity), "try_from") => {
                    if args.len() != 1 {
                        self.diagnostics.push(Diagnostic::error("try_from expects one integer argument")
                            .with_code("E0309").with_primary(call_span, "incorrect argument count"));
                    }
                    for a in args {
                        let got = self.check_expr(&a.value, None);
                        if !matches!(self.tctx.zonk(&got, true), Ty::Int(_) | Ty::Error) {
                            self.diagnostics.push(Diagnostic::error("try_from requires an integer")
                                .with_code("E0304").with_primary(a.span, "expected an integer"));
                        }
                    }
                    return Ty::Option(Box::new(Ty::Int(ity)));
                }
                (Ty::Float(fty), "from_bits") => {
                    let expected = match fty {
                        FloatTy::F32 => Ty::Int(IntTy::U32),
                        FloatTy::F64 => Ty::Int(IntTy::U64),
                    };
                    if args.len() != 1 {
                        self.diagnostics.push(
                            Diagnostic::error("from_bits expects one unsigned integer argument")
                                .with_code("E0309")
                                .with_primary(call_span, "incorrect argument count"),
                        );
                    }
                    for a in args {
                        let got = self.check_expr(&a.value, Some(&expected));
                        let resolved = self.tctx.zonk(&got, true);
                        if resolved != expected && !matches!(resolved, Ty::Error) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "expected `{}`, found `{}`",
                                    expected.display(self.hir),
                                    resolved.display(self.hir)
                                ))
                                .with_code("E0304")
                                .with_primary(a.span, "mismatched argument type"),
                            );
                        }
                    }
                    return Ty::Float(fty);
                }
                (Ty::TypeParam(tp_idx, tp_name), m) => {
                    if let Some((trait_id, mid)) =
                        self.resolve_type_param_trait_method(tp_idx, &tp_name, m, method_span, args)
                    {
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            self.record_call_edge(mid);
                            self.require_callee_caps(mid, &sig.needs, call_span);
                            let tp_ty = Ty::TypeParam(tp_idx, tp_name);
                            let sig = subst_trait_self_sig(&sig, trait_id, &tp_ty);
                            let g_vars: Vec<Ty> = (0..sig.num_generics)
                                .map(|i| {
                                    type_args
                                        .get(i)
                                        .map(|t| self.lower_hir_type(t))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                                })
                                .collect();
                            self.check_call_against_sig(m, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(m, &sig.generic_bounds, &g_vars, call_span);
                            self.call_trait_ids.insert(call_id, trait_id);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                    return Ty::Error;
                }
                (Ty::Named(def_id, explicit_args), m) => {
                    if m == "check" {
                        for a in args {
                            let _ = self.check_expr(&a.value, None);
                        }
                        return Ty::Result(
                            Box::new(Ty::Named(def_id, Vec::new())),
                            Box::new(Ty::CheckError),
                        );
                    }
                    // Enum tuple-variant constructor `Shape.Circle(2.0)`.
                    if let Some(edef) = self.hir.enums.get(&def_id).cloned() {
                        if let Some(v) = edef.variants.iter().find(|v| v.name == m) {
                            if let HirVariantKind::Tuple(ts) = &v.kind {
                                let vars: Vec<_> = edef.generics.iter()
                                    .map(|_| self.tctx.fresh(InferKind::General)).collect();
                                self.check_variant_args(ts, &vars, args, call_span);
                                return Ty::Named(def_id, vars);
                            }
                        }
                    }
                    let resolved_mid = if let Some(&mid) =
                        self.hir.inherent_methods.get(&(def_id, m.to_owned()))
                    {
                        Some(mid)
                    } else if let Some(cands) =
                        self.hir.all_trait_impl_methods.get(&(def_id, m.to_owned()))
                    {
                        if cands.len() > 1 {
                            self.emit_ambiguous_trait_method(def_id, m, method_span, cands);
                            for a in args {
                                let _ = self.check_expr(&a.value, None);
                            }
                            return Ty::Error;
                        }
                        cands.first().map(|c| c.fn_id)
                    } else {
                        None
                    };
                    if let Some(mid) = resolved_mid {
                        if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                            self.record_call_edge(mid);
                            self.require_callee_caps(mid, &sig.needs, call_span);
                            let g_vars: Vec<Ty> = (0..sig.num_generics)
                                .map(|i| {
                                    explicit_args
                                        .get(i)
                                        .cloned()
                                        .or_else(|| type_args.get(i).map(|t| self.lower_hir_type(t)))
                                        .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                                })
                                .collect();
                            self.check_call_against_sig(m, &sig, &g_vars, args, false, None, call_span);
                            self.verify_trait_bounds(m, &sig.generic_bounds, &g_vars, call_span);
                            if !g_vars.is_empty() {
                                self.generic_call(call_id, mid, call_span, g_vars.clone());
                            }
                            let ret = subst_ty(&sig.ret, &g_vars);
                            self.reject_t10_in_restricted_fn(&ret, call_span);
                            return ret;
                        }
                    }
                    if m.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
                        if let Some(edef) = self.hir.enums.get(&def_id).cloned() {
                            self.emit_unknown_variant(&edef, m, "", method_span);
                            for a in args {
                                let _ = self.check_expr(&a.value, None);
                            }
                            return Ty::Error;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error(format!("no associated function `{m}` found"))
                            .with_code("E0310")
                            .with_primary(method_span, "unknown associated function"),
                    );
                    return Ty::Error;
                }
                (other, m) => {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    if !matches!(other, Ty::Error | Ty::Infer(_)) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "no associated function `{m}` found for type `{}`",
                                other.display(self.hir)
                            ))
                            .with_code("E0310")
                            .with_primary(method_span, "unknown associated function"),
                        );
                    }
                    return Ty::Error;
                }
            }
        }

        // Trait-bounded generic type parameter method calls (`src.next_byte()` where `S: ByteSource`).
        if let Ty::TypeParam(tp_idx, ref tp_name) = resolved {
            if method == "clone"
                && args.is_empty()
                && self
                    .current_fn_id
                    .and_then(|id| self.hir.fns.get(&id))
                    .is_some_and(|f| f.builtin_owner.is_some() || f.from_std)
            {
                return resolved;
            }
            if let Some((trait_id, mid)) =
                self.resolve_type_param_trait_method(tp_idx, tp_name, method, method_span, args)
            {
                if let Some(sig) = self.fn_sigs.get(&mid).cloned() {
                    self.record_call_edge(mid);
                    if sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut) {
                        self.mut_access_exprs.insert(base.id);
                        self.check_receiver_mut_exclusivity(base, args, call_span);
                        if let Some(root) = self.place_root_local(base) {
                            self.invalidate_place_views(root, base, None, call_span);
                        }
                    } else if sig.params.first().is_some_and(|p| p.1 == ParamMode::Take) {
                        if self.non_copy_index_ids.contains(&base.id) && !resolved.is_copy(self.hir) {
                            self.diagnostics.push(
                                Diagnostic::error("cannot copy non-Copy element out of collection")
                                    .with_code("E0401")
                                    .with_primary(base.span, "cannot pass non-Copy element by `take`"),
                            );
                        }
                        self.mark_moved_if_non_copy(base, &resolved);
                    }
                    self.require_capabilities(&sig.needs, call_span);
                    let sig = subst_trait_self_sig(&sig, trait_id, &resolved);
                    let g_vars: Vec<Ty> = (0..sig.num_generics)
                        .map(|i| {
                            type_args
                                .get(i)
                                .map(|t| self.lower_hir_type(t))
                                .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
                        })
                        .collect();
                    self.check_call_against_sig(method, &sig, &g_vars, args, true, Some(base), call_span);
                    self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
                    self.call_trait_ids.insert(call_id, trait_id);
                    if !g_vars.is_empty() {
                        self.generic_call(call_id, mid, call_span, g_vars.clone());
                    }
                    let ret = subst_ty(&sig.ret, &g_vars);
                    self.reject_t10_in_restricted_fn(&ret, call_span);
                    return ret;
                }
            }
            return Ty::Error;
        }

        // User-defined inherent and trait methods on structs/enums (including views & generic containers!).
        let (recv_named, recv_view_mut) = match &resolved {
            Ty::Named(def_id, recv_args) => (Some((*def_id, recv_args.clone())), None),
            Ty::View(inner) => match self.tctx.resolve(inner) {
                Ty::Named(def_id, recv_args) => (Some((def_id, recv_args)), Some(false)),
                _ => (None, None),
            },
            Ty::MutView(inner) => match self.tctx.resolve(inner) {
                Ty::Named(def_id, recv_args) => (Some((def_id, recv_args)), Some(true)),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if let Some((def_id, recv_args)) = recv_named {
            let resolved_mid = if let Some(&mid) =
                self.hir.inherent_methods.get(&(def_id, method.to_owned()))
            {
                Some(mid)
            } else if let Some(cands) =
                self.hir.all_trait_impl_methods.get(&(def_id, method.to_owned()))
            {
                if cands.len() > 1 {
                    self.emit_ambiguous_trait_method(def_id, method, method_span, cands);
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Error;
                }
                cands.first().map(|c| c.fn_id)
            } else {
                None
            };
            if let Some(mid) = resolved_mid {
                if let Some(ret) = self.check_resolved_inherent_method(
                    base,
                    &resolved,
                    recv_view_mut,
                    &recv_args,
                    method,
                    type_args,
                    args,
                    call_id,
                    call_span,
                    mid,
                ) {
                    return ret;
                }
            }
        }

        // Embedded `std/` inherent methods attached to built-in types.
        if let Some((sym, recv_args)) = crate::ty::builtin_method_owner(&resolved) {
            if let Some(&mid) = self
                .hir
                .builtin_inherent_methods
                .get(&(sym, method.to_owned()))
            {
                let view_mut = match &resolved {
                    Ty::View(_) => Some(false),
                    Ty::MutView(_) => Some(true),
                    _ => None,
                };
                if let Some(ret) = self.check_resolved_inherent_method(
                    base,
                    &resolved,
                    view_mut,
                    &recv_args,
                    method,
                    type_args,
                    args,
                    call_id,
                    call_span,
                    mid,
                ) {
                    return ret;
                }
            }
        }

        // Built-in mutating methods invalidate borrowed views and require receiver exclusivity.
        if is_builtin_mutating_method(method) {
            self.check_receiver_mut_exclusivity(base, args, call_span);
            if let Some(root) = self.place_root_local(base) {
                self.invalidate_place_views(root, base, None, call_span);
            }
        }

        if matches!(resolved, Ty::Range(_)) && matches!(method, "step_by" | "rev") {
            let arity = usize::from(method == "step_by");
            if args.len() != arity {
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} arguments"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for arg in args {
                let ty = self.check_expr(&arg.value, None);
                if !matches!(self.tctx.zonk(&ty, true), Ty::Int(_) | Ty::Error) {
                    self.diagnostics.push(Diagnostic::error("step_by requires a positive integer")
                        .with_code("E0304").with_primary(arg.span, "expected integer"));
                }
            }
            return resolved;
        }

        // The method and free-function forms must agree on operand precision.
        let float_method = matches!(method, "pow" | "exp" | "log" | "log2" | "tan" | "sin" | "cos"
            | "asin" | "acos" | "atan" | "atan2" | "hypot" | "fract" | "sqrt"
            | "floor" | "ceil" | "round" | "round_i32" | "trunc_i32" | "ceil_i32" | "floor_i32" | "to_u32");
        let float_receiver = matches!(resolved, Ty::Float(_) | Ty::Infer(crate::ty::InferVar { kind: InferKind::Float, .. }));
        let integer_receiver = matches!(resolved, Ty::Int(_) | Ty::Infer(crate::ty::InferVar { kind: InferKind::Int, .. }));
        let scalar_method = matches!(method, "abs" | "min" | "max" | "clamp" | "to_f32" | "to_f64");
        if (float_method && float_receiver) || (scalar_method && (integer_receiver || float_receiver)) {
            let arity = match method {
                "pow" | "min" | "max" | "atan2" | "hypot" => 1,
                "clamp" => 2,
                _ => 0,
            };
            if !type_args.is_empty() {
                self.diagnostics.push(Diagnostic::error(format!("{method} takes no type arguments"))
                    .with_code("E0309").with_primary(call_span, "remove the type arguments"));
            } else if args.len() != arity {
                let noun = if arity == 1 { "argument" } else { "arguments" };
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} {noun}"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for a in args {
                let got = self.check_expr(&a.value, Some(&resolved));
                if !self.tctx.unify(&got, &resolved) {
                    self.type_mismatch(a.span, &resolved, &got);
                }
            }
            return match method {
                "round_i32" | "trunc_i32" | "ceil_i32" | "floor_i32" => Ty::Int(IntTy::I32),
                "to_u32" => Ty::Int(IntTy::U32),
                "to_f32" => Ty::Float(FloatTy::F32),
                "to_f64" => Ty::Float(FloatTy::F64),
                _ => resolved,
            };
        }

        if integer_receiver && method == "pow" {
            if args.len() != 1 {
                self.diagnostics.push(Diagnostic::error("pow expects 1 u32 exponent argument")
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            for a in args {
                let got = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                if !self.tctx.unify(&got, &Ty::Int(IntTy::U32)) {
                    self.type_mismatch(a.span, &Ty::Int(IntTy::U32), &got);
                }
            }
            return resolved;
        }

        if integer_receiver && matches!(method,
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem"
            | "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg"
            | "wrapping_shl" | "wrapping_shr" | "rotate_left" | "rotate_right" | "saturating_add" | "saturating_sub" | "saturating_mul")
        {
            let arity = usize::from(method != "wrapping_neg");
            if args.len() != arity {
                self.diagnostics.push(Diagnostic::error(format!("{method} expects {arity} arguments"))
                    .with_code("E0309").with_primary(call_span, "incorrect argument count"));
            }
            let operand = if matches!(method, "wrapping_shl" | "wrapping_shr" | "rotate_left" | "rotate_right") {
                Ty::Int(IntTy::U32)
            } else {
                resolved.clone()
            };
            for a in args {
                let got = self.check_expr(&a.value, Some(&operand));
                if !self.tctx.unify(&got, &operand) {
                    self.type_mismatch(a.span, &operand, &got);
                }
            }
            return if method.starts_with("checked_") { Ty::Option(Box::new(resolved)) } else { resolved };
        }

        if method == "sort_by" && matches!(resolved, Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_)) {
            if args.len() != 1 {
                self.diagnostics.push(
                    Diagnostic::error("sort_by expects 1 comparator closure argument")
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect argument count"),
                );
            }
            if let Some(root) = self.place_root_local(base) {
                if self.hir.local(root).is_some_and(|l| !l.is_mut) && !matches!(resolved, Ty::Slice(_)) {
                    self.diagnostics.push(
                        Diagnostic::error("sort_by requires a mutable array, slice, or Vec")
                            .with_code("E0405")
                            .with_primary(base.span, "declare the binding with `let mut`"),
                    );
                }
            }
            if self.is_shared_view(base) {
                self.diagnostics.push(
                    Diagnostic::error("cannot sort through a shared slice")
                        .with_code("E0405")
                        .with_primary(base.span, "read-only view"),
                );
            }
            let elem_ty = match &resolved {
                Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem) => {
                    self.tctx.zonk(elem, true)
                }
                _ => unreachable!(),
            };
            if !matches!(elem_ty, Ty::Infer(_) | Ty::TypeParam(..)) && !elem_ty.is_copy(self.hir) {
                self.diagnostics.push(
                    Diagnostic::error("cannot sort non-Copy elements with `sort_by`")
                        .with_code("E0401")
                        .with_primary(
                            base.span,
                            "elements must be Copy to sort in place with `sort_by`",
                        ),
                );
            }
        }

        // Integer literals may still acquire a narrower source type from
        // later constraints. Resolve only the destination here.
        if integer_receiver {
            if let Some((dst, _)) = IntTy::conversion(method) {
                if !args.is_empty() || !type_args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(format!("`{method}()` takes no arguments"))
                            .with_code("E0309")
                            .with_primary(call_span, "expected no type or value arguments"),
                    );
                }
                return Ty::Int(dst);
            }
        }

        // Use the integer default for lookup only. Later constraints can
        // still determine the source width, e.g. for count_ones().
        let resolved = if integer_receiver && matches!(resolved, Ty::Infer(_)) {
            self.tctx.zonk(&resolved, true)
        } else {
            resolved
        };
        if let Some(ret) = self.check_builtin_method(&resolved, method, args, call_span) {
            self.record_builtin_storage(base, &resolved, method, args, call_span);
            return ret;
        }

        // Callable struct field (`btn.on_click(arg)` where field has type `Fn`/`FnMut`/`FnOnce`).
        if let Ty::Named(sid, ref sargs) = resolved {
            let field_ty = self
                .hir
                .structs
                .get(&sid)
                .and_then(|s| s.fields.iter().find(|f| f.name == method))
                .map(|f| subst_ty(&resolve_hir_type(self.hir, &f.ty), sargs));
            if let Some(Ty::Closure { kind, params, ret }) = field_ty {
                if kind == crate::ty::ClosureKind::FnMut {
                    self.mut_access_exprs.insert(base.id);
                    self.check_receiver_mut_exclusivity(base, args, call_span);
                    if let Some(root) = self.place_root_local(base) {
                        self.invalidate_place_views(root, base, None, call_span);
                    }
                }
                if args.len() != params.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "field closure `{method}` expects {} argument(s), got {}",
                            params.len(),
                            args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "argument count mismatch"),
                    );
                }
                for (a, (_, pty)) in args.iter().zip(params.iter()) {
                    let got = self.check_expr(&a.value, Some(pty));
                    if !self.can_coerce_t10(&got, pty) && !self.tctx.unify_coerce(&got, pty) {
                        self.type_mismatch(a.span, pty, &got);
                    }
                }
                return *ret;
            }
        }

        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        if !matches!(resolved, Ty::Error | Ty::Never) {
            let mut diag = Diagnostic::error(format!(
                "no method named `{method}` found for type `{}`",
                resolved.display(self.hir)
            ))
            .with_code("E0310")
            .with_primary(method_span, "unknown method");
            if matches!(method, "as_ptr" | "as_mut_ptr")
                && matches!(&resolved, Ty::VecList(_) | Ty::Slice(_) | Ty::Array(..))
            {
                diag = diag.with_help(
                    "pass the slice or `Vec` directly to `extern \"c\"` functions taking `Ptr<u8>` / `MutPtr<u8>` instead of raw pointers",
                );
            }
            self.diagnostics.push(diag);
        }
        Ty::Error
    }

    #[allow(clippy::too_many_arguments)]
    fn check_resolved_inherent_method(
        &mut self,
        base: &HirExpr,
        resolved: &Ty,
        recv_view_mut: Option<bool>,
        recv_args: &[Ty],
        method: &str,
        type_args: &[HirType],
        args: &[HirCallArg],
        call_id: HirId,
        call_span: Span,
        mid: DefId,
    ) -> Option<Ty> {
        let sig = self.fn_sigs.get(&mid).cloned()?;
        self.record_call_edge(mid);
        if sig.params.first().is_some_and(|p| p.1 == ParamMode::Mut) {
            if recv_view_mut == Some(false) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot call `mut self` method `{method}` on a read-only `view`"
                    ))
                    .with_code("E0405")
                    .with_primary(call_span, "receiver is a read-only `view`")
                    .with_help("use `mut` instead of `view` for the receiver"),
                );
            }
            self.mut_access_exprs.insert(base.id);
            self.check_receiver_mut_exclusivity(base, args, call_span);
            if let Some(root) = self.place_root_local(base) {
                self.invalidate_place_views(root, base, None, call_span);
            }
        } else if sig.params.first().is_some_and(|p| p.1 == ParamMode::Take) {
            if recv_view_mut.is_some() {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "cannot call `take self` method `{method}` on a borrowed view"
                    ))
                    .with_code("E0405")
                    .with_primary(call_span, "cannot move out of a borrowed view")
                    .with_help("pass an owned value or use a read/`mut` method"),
                );
            }
            self.mark_moved_if_non_copy(base, resolved);
        }
        self.require_capabilities(&sig.needs, call_span);
        let mut g_vars: Vec<Ty> = Vec::with_capacity(sig.num_generics);
        for i in 0..sig.impl_generics_count {
            g_vars.push(
                recv_args
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
            );
        }
        for i in sig.impl_generics_count..sig.num_generics {
            let m_idx = i - sig.impl_generics_count;
            g_vars.push(
                type_args
                    .get(m_idx)
                    .map(|t| self.lower_hir_type(t))
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General)),
            );
        }
        self.check_call_against_sig(method, &sig, &g_vars, args, true, Some(base), call_span);
        self.verify_trait_bounds(method, &sig.generic_bounds, &g_vars, call_span);
        if !g_vars.is_empty() {
            self.generic_call(call_id, mid, call_span, g_vars.clone());
        }
        let ret = subst_ty(&sig.ret, &g_vars);
        self.reject_t10_in_restricted_fn(&ret, call_span);
        Some(ret)
    }

    fn check_builtin_method(&mut self, recv: &Ty, method: &str, args: &[HirCallArg], call_span: Span) -> Option<Ty> {
        if let Some(ret) = self.check_table_method(recv, method, args, call_span) {
            return Some(ret);
        }
        match (recv, method) {
            (Ty::Named(id, _), "to_u32") if args.is_empty() && self.hir.enums.get(id)
                .is_some_and(|e| e.variants.iter().all(|v| matches!(v.kind, HirVariantKind::Unit))) =>
                Some(Ty::Int(IntTy::U32)),
            (Ty::Int(_), "count_ones" | "leading_zeros" | "trailing_zeros") if args.is_empty() =>
                Some(Ty::Int(IntTy::U32)),
            (Ty::Float(FloatTy::F32), "to_bits") if args.is_empty() => Some(Ty::Int(IntTy::U32)),
            (Ty::Float(FloatTy::F64), "to_bits") if args.is_empty() => Some(Ty::Int(IntTy::U64)),

            (Ty::Float(_), "trunc_i64" | "to_i64") if args.is_empty() => Some(Ty::Int(IntTy::I64)),
            (Ty::Int(_) | Ty::Float(_), "clamp_u8" | "wrap_u8") if args.is_empty() => Some(Ty::Int(IntTy::U8)),

            // Vector methods
            (Ty::Vec(VecElem::F32, _), "len" | "length" | "len_sq") => Some(Ty::Float(FloatTy::F32)),
            (Ty::Vec(el, n), "normalize") => Some(Ty::Vec(*el, *n)),
            (Ty::Vec(VecElem::F32, _), "dot" | "distance") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(recv));
                }
                Some(Ty::Float(FloatTy::F32))
            }

            // SoA table<T> methods
            (Ty::Table(_), "len") => Some(Ty::Int(IntTy::Usize)),
            (Ty::Table(_), "is_empty") => Some(Ty::Bool),
            (Ty::Table(_), "reserve" | "clear") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::Usize)));
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "insert") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                Some(Ty::Id(elem.clone()))
            }
            (Ty::Table(elem), "try_insert") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                Some(Ty::Result(
                    Box::new(Ty::Id(elem.clone())),
                    Box::new(Ty::CapacityError),
                ))
            }
            (Ty::Table(elem), "get" | "remove" | "swap_remove") => {
                if let Some(id_arg) = args.first() {
                    let it = self.check_expr(&id_arg.value, Some(&Ty::Id(elem.clone())));
                    let _ = self.tctx.unify(&it, &Ty::Id(elem.clone()));
                }
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Table(elem), "retain_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Mut, (**elem).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "retain_id_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Read, Ty::Id(elem.clone())),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "for_each_pair_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Mut, (**elem).clone()),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Unit),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                Some(Ty::Unit)
            }
            (Ty::Table(elem), "pair_mut") => {
                let r_ty = self.tctx.fresh(InferKind::General);
                if let Some(a) = args.first() {
                    let _ = self.check_expr(&a.value, Some(&Ty::Id(elem.clone())));
                }
                if let Some(b) = args.get(1) {
                    let _ = self.check_expr(&b.value, Some(&Ty::Id(elem.clone())));
                }
                if let Some(cb) = args.get(2) {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Mut, (**elem).clone()),
                            (ParamMode::Mut, (**elem).clone()),
                        ],
                        ret: Box::new(r_ty.clone()),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Option(Box::new(r_ty)))
            }
            (Ty::Table(_), "stats") => Some(Ty::TableStats),

            // Arrays, Slices, Vec<T>, String/str
            (Ty::Str, "as_bytes") if args.is_empty() => Some(Ty::Slice(Box::new(Ty::Int(IntTy::U8)))),
            (Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_) | Ty::String | Ty::Str, "len") => {
                Some(Ty::Int(IntTy::Usize))
            }
            (Ty::Array(_, _) | Ty::Slice(_) | Ty::VecList(_) | Ty::String | Ty::Str, "is_empty") => {
                Some(Ty::Bool)
            }
            (Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem), "sort_by") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![
                            (ParamMode::Read, (**elem).clone()),
                            (ParamMode::Read, (**elem).clone()),
                        ],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    if !self.tctx.unify(&ct, &exp_cb) {
                        self.type_mismatch(cb.span, &exp_cb, &ct);
                    }
                }
                Some(Ty::Unit)
            }
            // Tape<I>, Run<W, I>, Branch<W, I, P>
            (Ty::Tape(_), "len") => Some(Ty::Int(IntTy::Usize)),
            (Ty::Tape(i), "get") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Option(i.clone()))
            }
            (Ty::Tape(i), "shift") => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(
                    Box::new(Ty::Tape(i.clone())),
                    Box::new(Ty::TapeError),
                ))
            }
            (Ty::Run(w, _), "at") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Result(w.clone(), Box::new(Ty::HistoryError)))
            }
            (Ty::Run(w, _), "final_state") => Some((**w).clone()),
            (Ty::Run(w, i), "branch") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                let p = self.tctx.fresh(InferKind::General);
                Some(Ty::Result(
                    Box::new(Ty::Branch(w.clone(), i.clone(), Box::new(p))),
                    Box::new(Ty::HistoryError),
                ))
            }
            (Ty::Run(w, _), "first") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Option(Box::new(Ty::Tuple(vec![
                    Ty::Int(IntTy::U32),
                    (**w).clone(),
                ]))))
            }
            (Ty::Run(w, _), "contains") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Bool)
            }
            (Ty::Run(w, i), "diff") => {
                let obs_ty = self.tctx.fresh(InferKind::General);
                if let Some(other) = args.first() {
                    let _ = self.check_expr(&other.value, Some(&Ty::Run(w.clone(), i.clone())));
                }
                if let Some(cb) = args.get(1) {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Read, (**w).clone())],
                        ret: Box::new(obs_ty.clone()),
                        needs: Vec::new(),
                    };
                    let _ = self.check_expr(&cb.value, Some(&exp_cb));
                }
                Some(Ty::Result(
                    Box::new(Ty::Option(Box::new(Ty::DiffWitness(Box::new(obs_ty))))),
                    Box::new(Ty::HistoryError),
                ))
            }
            (Ty::Branch(_, _, p), "set_params") => {
                if let Some(arg) = args.first() {
                    let pt = self.check_expr(&arg.value, Some(p));
                    let _ = self.tctx.unify(&pt, p);
                }
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::HistoryError)))
            }
            (Ty::Branch(_, _, _), "set_step") => {
                for a in args {
                    let _ = self.check_expr(&a.value, None);
                }
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::HistoryError)))
            }
            (Ty::Branch(w, i, _), "run") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&Ty::Int(IntTy::U32)));
                }
                Some(Ty::Result(
                    Box::new(Ty::Run(w.clone(), i.clone())),
                    Box::new(Ty::HistoryError),
                ))
            }
            _ => None,
        }
    }

    fn check_match(
        &mut self,
        scrutinee: &HirExpr,
        arms: &[HirMatchArm],
        expected: Option<&Ty>,
        match_span: Span,
    ) -> Ty {
        // Indexed patterns inspect an element in place. Non-copy payloads
        // are shared borrows, which MIR verifies cannot escape as owners.
        if matches!(scrutinee.kind, HirExprKind::Index { .. }) {
            self.borrowed_place_exprs.insert(scrutinee.id);
        }
        let previous = self.split_scrutinee.replace(scrutinee.id);
        let sc_ty = self.check_expr(scrutinee, None);
        self.split_scrutinee = previous;
        let split = match &scrutinee.kind {
            HirExprKind::MethodCall { base, method, .. } if method == "split_at_mut" || method == "split_at" =>
                self.place_root_local(base).map(|owner| (owner, method == "split_at_mut")),
            _ => None,
        };
        let sc_resolved = self.tctx.resolve(&sc_ty);
        let scrutinee_aliases = self.view_alias_places(scrutinee);
        let indexed = matches!(scrutinee.kind, HirExprKind::Index { .. });
        if !indexed && matches!(&sc_resolved, Ty::Named(id, _) if self.hir.enums.contains_key(id)) {
            self.mark_moved_if_non_copy(scrutinee, &sc_resolved);
        }
        let mut out_ty = expected
            .cloned()
            .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
        let before_moved = self.moved_locals.clone();
        let mut merged_moved: Option<HashMap<LocalId, Span>> = None;
        self.view_branches.begin();
        for arm in arms {
            let saved_scope = self.in_scope_locals.len();
            self.moved_locals = before_moved.clone();
            let prev_match_arm = self.in_match_arm;
            self.in_match_arm = true;
            self.bind_pattern(&arm.pattern, &sc_resolved);
            self.in_match_arm = prev_match_arm;
            let depth = self.split_owners.len();
            if let Some((owner, mutable)) = split {
                let mut locals = HashSet::new();
                collect_pat_locals(&arm.pattern, &mut locals);
                if mutable && !locals.is_empty() {
                    self.split_owners.push((owner, scrutinee.span));
                    // A split of a borrowed view also borrows its backing collection.
                    // Growing that collection can relocate both halves.
                    if let Some(view) = self.borrowed_views.get(&owner) {
                        for backing in PlacePath::roots(&view.sources) {
                            if backing != owner {
                                self.split_owners.push((backing, scrutinee.span));
                            }
                        }
                    }
                }
                for local in locals {
                    // Mutable halves are distinct owners until the arm ends.
                    // A nested view must be invalidated only by writes to its own half.
                    if !mutable {
                        self.shared_slices.insert(local);
                        self.borrowed_views.insert(local, BorrowedViewInfo { fields: Box::default(), sources: vec![PlacePath::local(owner)], view_aliases: Vec::new(), string_init: None, col_fields: None, invalidated_at: None });
                    }
                }
            } else if views::contains_return_view_in(self.hir, &self.tctx.zonk(&sc_resolved, false)) {
                let owners = self.view_sources(scrutinee);
                if !owners.is_empty() || self.is_static_view_expr(scrutinee) {
                    self.record_borrowed_view_pattern(&arm.pattern, &owners, None);
                }
            }
            // Matching an indexed row borrows non-Copy payloads in place.
            // Even a binding typed String can be an alias of the collection.
            if indexed {
                if let Some(place) = self.extract_place_path(scrutinee) {
                    let mut bound = HashSet::new();
                    collect_pat_locals(&arm.pattern, &mut bound);
                    for id in bound {
                        if self.local_types.get(&id).is_some_and(|ty| !self.copy_proven(ty)) {
                            self.borrowed_views.entry(id).or_default().sources.push(place.clone());
                        }
                    }
                }
            }
            if !scrutinee_aliases.is_empty() {
                self.record_pattern_view_aliases(&arm.pattern, &scrutinee_aliases, false);
            }
            if let Some(ref g) = arm.guard {
                let gty = self.check_expr(g, Some(&Ty::Bool));
                if !self.tctx.unify(&gty, &Ty::Bool) {
                    self.type_mismatch(g.span, &Ty::Bool, &gty);
                }
            }
            let bty = self.check_expr(&arm.body, Some(&out_ty));
            self.in_scope_locals.truncate(saved_scope);
            self.split_owners.truncate(depth);
            self.view_branches.finish_arm(&mut self.borrowed_views, self.conditional_writes || bty != Ty::Never);
            if bty != Ty::Never {
                let arm_moved = self.moved_locals.clone();
                match &mut merged_moved {
                    None => merged_moved = Some(arm_moved),
                    Some(acc) => {
                        for (k, v) in arm_moved {
                            acc.entry(k).or_insert(v);
                        }
                    }
                }
            }
            if !self.tctx.unify(&out_ty, &bty) {
                let out_r = self.tctx.resolve(&out_ty);
                let bty_r = self.tctx.resolve(&bty);
                let view_str_pair = |x: &Ty, y: &Ty| {
                    matches!((x, y), (Ty::View(inner) | Ty::MutView(inner), Ty::Str)
                        if self.tctx.resolve(inner) == Ty::String)
                };
                if expected.is_none() && view_str_pair(&out_r, &bty_r) {
                    out_ty = Ty::Str;
                } else if view_str_pair(&bty_r, &out_r) {
                    // `view String` coerces to `str` during MIR lowering.
                } else {
                    self.type_mismatch(arm.body.span, &out_ty, &bty);
                }
            }
            if matches!(self.tctx.resolve(&out_ty), Ty::Infer(_)) && !matches!(bty, Ty::Never) {
                out_ty = bty;
            }
        }
        self.view_branches.end(&mut self.borrowed_views);
        self.moved_locals = merged_moved.unwrap_or(before_moved);
        let ty = self.tctx.zonk(&sc_resolved, true);
        if let Some(diagnostic) = check_match_exhaustiveness(
            self.hir, &ty, arms, match_span, self.pointer_width, &|t| self.lower_hir_type(t),
        ) {
            self.diagnostics.push(diagnostic);
        }
        out_ty
    }

    fn check_for(
        &mut self,
        binders: &[(bool, HirPattern)],
        iter: &HirExpr,
        body: &HirBlock,
        for_span: Span,
    ) -> Ty {
        let iter_ty = self.check_expr(iter, None);
        let iter_res = match self.tctx.resolve(&iter_ty) {
            Ty::View(inner) | Ty::MutView(inner) => *inner,
            other => other,
        };
        let mut pushed_mut_iter = false;

        let iter_place = match &iter.kind {
            HirExprKind::MethodCall { base, method, args, .. }
                if method == "iter"
                    && args.is_empty()
                    && matches!(iter_res, Ty::Iter(_)) =>
            {
                base.as_ref()
            }
            _ => iter,
        };
        if matches!(iter_res, Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::String | Ty::Iter(_)) {
            if let Some((mutable, _)) = binders.first() {
                if *mutable && (binders.len() > 1 || matches!(iter_res, Ty::String | Ty::Set(_) | Ty::Iter(_))) {
                    self.diagnostics.push(Diagnostic::error("cannot mutate a collection key, index or UTF-8 byte")
                        .with_code("E0405").with_primary(for_span, "read-only binding"));
                }
            }
            if binders.iter().any(|(m, _)| *m) && !self.place_root_local(iter_place)
                .is_some_and(|id| self.hir.local(id).is_some_and(|l| l.is_mut)) {
                self.diagnostics.push(Diagnostic::error("mutable iteration requires a mutable collection")
                    .with_code("E0405").with_primary(iter.span, "read-only collection"));
            }
            if let Some(place) = self.extract_place_path(iter_place) {
                self.active_mut_iters.push(ActiveMutIter { place, binder: "collection".into(), for_span });
                pushed_mut_iter = true;
            }
        }
        let saved_scope = self.in_scope_locals.len();
        match (&iter_res, binders.len()) {
            (Ty::Table(elem), 2) => {
                self.bind_pattern(&binders[0].1, &Ty::Id(elem.clone()));
                self.bind_pattern(&binders[1].1, elem);
                if binders[1].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[1].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Table(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
                if binders[0].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[0].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Columns(elem), 2) => {
                self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                self.bind_pattern(&binders[1].1, elem);
                if binders[1].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[1].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Columns(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
                if binders[0].0 {
                    if let Some(place) = self.extract_place_path(iter) {
                        let binder = pattern_name(&binders[0].1).unwrap_or("row").to_owned();
                        self.active_mut_iters.push(ActiveMutIter {
                            place,
                            binder,
                            for_span,
                        });
                        pushed_mut_iter = true;
                    }
                }
            }
            (Ty::Iter(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
            }
            (Ty::Iter(elem), n) => {
                if let Ty::Tuple(ts) = self.tctx.resolve(elem) {
                    if ts.len() == n {
                        for ((_, pat), t) in binders.iter().zip(ts.iter()) {
                            self.bind_pattern(pat, t);
                        }
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error(format!("expected {} tuple binding(s), got {n}", ts.len()))
                                .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
                        );
                    }
                } else if n == 2 {
                    self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                    self.bind_pattern(&binders[1].1, elem);
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("expected one iterator element binding")
                            .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
                    );
                }
            }
            (Ty::Array(elem, _) | Ty::Slice(elem) | Ty::VecList(elem), n) => {
                if n > 1 {
                    if let Ty::Tuple(ts) = self.tctx.resolve(elem) {
                        for ((_, pat), t) in binders.iter().zip(ts.iter()) {
                            self.bind_pattern(pat, t);
                        }
                    } else if n == 2 {
                        self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::Usize));
                        self.bind_pattern(&binders[1].1, elem);
                    } else {
                        self.diagnostics.push(Diagnostic::error("expected one value or an index and value")
                            .with_code("E0322").with_primary(for_span, "invalid loop bindings"));
                    }
                } else if let Some((_, pat)) = binders.first() {
                    self.bind_pattern(pat, elem);
                }
            }
            (Ty::Str | Ty::String, 1) if !binders[0].0 => {
                self.bind_pattern(&binders[0].1, &Ty::Int(IntTy::U8));
            }
            (Ty::Range(elem) | Ty::Option(elem), 1) => {
                self.bind_pattern(&binders[0].1, elem);
            }
            (Ty::Set(k), 1) => self.bind_pattern(&binders[0].1, k),
            (Ty::Set(_), _) => self.diagnostics.push(
                Diagnostic::error("expected one set key")
                    .with_code("E0322").with_primary(for_span, "invalid loop bindings"),
            ),
            (Ty::Map(k, v), 2) => {
                self.bind_pattern(&binders[0].1, k);
                self.bind_pattern(&binders[1].1, v);
            }
            (Ty::Map(k, v), 1)
                if matches!(&binders[0].1.kind, HirPatternKind::Tuple(ps) if ps.len() == 2) =>
            {
                if let HirPatternKind::Tuple(ps) = &binders[0].1.kind {
                    self.bind_pattern(&ps[0], k);
                    self.bind_pattern(&ps[1], v);
                }
            }
            _ => {
                let err = if matches!(iter_res, Ty::Error) {
                    Ty::Error
                } else {
                    self.tctx.fresh(InferKind::General)
                };
                for (_, pat) in binders {
                    self.bind_pattern(pat, &err);
                }
            }
        }

        // A loop binding copies a view descriptor from the iterable. Keep
        // every possible element owner, just as for a dynamic index.
        let iter_sources = self.view_sources(iter_place);
        if !iter_sources.is_empty() || self.is_static_view_expr(iter_place) {
            for (_, pat) in binders {
                self.record_borrowed_view_pattern(pat, &iter_sources, None);
            }
        }
        let mut iter_aliases = views::storage_place_paths(
            self.hir,
            iter_place,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in &mut iter_aliases {
            place.projs.push(PlaceProj::Index(None));
        }
        if !iter_aliases.is_empty() {
            for (_, pat) in binders {
                self.record_pattern_view_aliases(pat, &iter_aliases, true);
            }
        }
        self.loops.push(None);
        let _ = self.check_block(body, Some(&Ty::Unit));
        self.loops.pop();
        self.in_scope_locals.truncate(saved_scope);
        if pushed_mut_iter {
            let _ = self.active_mut_iters.pop();
        }
        Ty::Unit
    }

    fn check_closure(
        &mut self,
        params: &[(ParamMode, HirPattern, Option<HirType>)],
        ret_ann: Option<&HirType>,
        body: &HirExpr,
        expected: Option<&Ty>,
    ) -> Ty {
        let exp_closure_kind = expected.and_then(|e| match self.tctx.resolve(e) {
            Ty::Closure { kind, .. } => Some(kind),
            _ => None,
        });
        let exp_fn = expected.and_then(|e| match self.tctx.resolve(e) {
            Ty::Fn { params, ret, needs } => Some((params, *ret, needs)),
            Ty::Closure { params, ret, .. } => Some((params, *ret, Vec::new())),
            _ => None,
        });
        let saved_scope = self.in_scope_locals.len();
        let mut param_tys = Vec::new();
        for (i, (mode, pat, ann)) in params.iter().enumerate() {
            let pty = if let Some(t) = ann {
                self.lower_hir_type(t)
            } else if let Some((ref eps, _, _)) = exp_fn {
                eps.get(i)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_else(|| self.tctx.fresh(InferKind::General))
            } else {
                self.tctx.fresh(InferKind::General)
            };
            self.bind_pattern(pat, &pty);
            param_tys.push((*mode, pty));
        }
        let exp_ret = ret_ann
            .map(|r| self.lower_hir_type(r))
            .or_else(|| exp_fn.map(|(_, r, _)| r));
        let ret_hint = exp_ret
            .clone()
            .unwrap_or_else(|| self.tctx.fresh(InferKind::General));
        let outer_ret = self.cur_ret_ty.replace(ret_hint.clone());
        let outer_loops = std::mem::take(&mut self.loops);
        let outer_task = self.task_body;
        self.task_body = outer_task.filter(|&id| id == body.id);
        self.closure_depth += 1;
        let body_ty = self.check_expr(body, exp_ret.as_ref());
        self.closure_depth -= 1;
        self.task_body = outer_task;
        self.loops = outer_loops;
        self.cur_ret_ty = outer_ret;
        self.in_scope_locals.truncate(saved_scope);
        let ret_ty = if let Some(ref er) = exp_ret {
            let _ = self.tctx.unify_coerce(&body_ty, er);
            er.clone()
        } else {
            let _ = self.tctx.unify_coerce(&body_ty, &ret_hint);
            ret_hint
        };
        if let Some(kind) = exp_closure_kind {
            if kind == crate::ty::ClosureKind::Fn {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut mut_caps);
                if let Some((lid, cap_span)) = mut_caps.first() {
                    let cname = self.hir.local(*lid).map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`Fn` closure cannot mutably capture `{cname}`"
                        ))
                        .with_code("E0405")
                        .with_primary(*cap_span, "use `FnMut(...)` for mutable captures"),
                    );
                }
            }
            let cty = Ty::Closure {
                kind,
                params: param_tys,
                ret: Box::new(ret_ty),
            };
            self.reject_t10_in_restricted_fn(&cty, body.span);
            return cty;
        }
        Ty::Fn {
            params: param_tys,
            ret: Box::new(ret_ty),
            needs: Vec::new(),
        }
    }

    fn invalid_pattern(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error(message.into())
            .with_code("E0320").with_primary(span, "invalid pattern for this value"));
    }

    fn bind_positional<'t>(&mut self, span: Span, patterns: &[HirPattern], types: impl ExactSizeIterator<Item = &'t Ty>) {
        if patterns.len() != types.len() {
            self.invalid_pattern(span, format!("expected {} pattern field(s), found {}", types.len(), patterns.len()));
            return;
        }
        for (pattern, ty) in patterns.iter().zip(types) {
            self.bind_pattern(pattern, ty);
        }
    }

    fn bind_constructor(&mut self, pat: &HirPattern, ty: &Ty) {
        use crate::exhaust::{constructor_fields, Form};
        use HirEnumPatPayload as Payload;
        use HirPatternKind as Pat;

        if matches!(ty, Ty::Error | Ty::Never) {
            return;
        }
        let Some((form, types)) = constructor_fields(self.hir, ty, &pat.kind, self.pointer_width, &|t| self.lower_hir_type(t)) else {
            if let Pat::Path(res, _) | Pat::TupleStruct { res, .. } | Pat::Struct { res, .. } = &pat.kind {
                if let (Resolution::Variant(found, _) | Resolution::Def(found), Ty::Named(expected, _)) = (res, ty) {
                    if found != expected {
                        self.type_mismatch(pat.span, ty, &Ty::Named(*found, Vec::new()));
                        return;
                    }
                }
            }
            self.invalid_pattern(pat.span, format!("constructor does not belong to `{}`", ty.display(self.hir)));
            return;
        };
        match &pat.kind {
            Pat::Path(..) | Pat::EnumShorthand { payload: Payload::Unit, .. } if form == Form::Unit => {}
            Pat::TupleStruct { fields, .. } | Pat::EnumShorthand { payload: Payload::Tuple(fields), .. }
                if form == Form::Tuple => {
                self.bind_positional(pat.span, fields, types.iter().map(|(_, ty)| ty));
            }
            Pat::Struct { fields, .. } | Pat::EnumShorthand { payload: Payload::Struct { fields, .. }, .. }
                if form == Form::Record => {
                let mut seen = HashSet::new();
                for field in fields {
                    let Some((_, ty)) = types.iter().find(|(name, _)| *name == Some(&field.name)) else {
                        self.invalid_pattern(field.span, format!("unknown pattern field `{}`", field.name));
                        continue;
                    };
                    if !seen.insert(&field.name) {
                        self.invalid_pattern(field.span, format!("duplicate pattern field `{}`", field.name));
                    }
                    if let Some(local) = field.shorthand_local {
                        self.local_types.insert(local, ty.clone());
                        self.push_scope_local(local);
                    }
                    if let Some(inner) = &field.pattern {
                        self.bind_pattern(inner, ty);
                    }
                }
            }
            _ => self.invalid_pattern(pat.span, "pattern does not match the declared payload shape"),
        }
    }

    fn bind_pattern(&mut self, pat: &HirPattern, ty: &Ty) {
        let resolved = self.tctx.resolve(ty);
        match &pat.kind {
            HirPatternKind::Wildcard | HirPatternKind::Error => {}
            HirPatternKind::Binding {
                local,
                name,
                is_mut,
                subpattern,
            } => {
                if self.in_match_arm
                    && !*is_mut
                    && subpattern.is_none()
                    && name.starts_with(|c: char| c.is_ascii_uppercase())
                {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "unknown constant or enum variant `{name}` in `match` pattern"
                        ))
                        .with_code("E0211")
                        .with_primary(
                            pat.span,
                            "capitalized names in `match` arms must refer to a constant or enum variant",
                        )
                        .with_help(
                            "check the spelling, qualify an enum variant as `Type.Variant`, or use a lowercase name to bind a variable",
                        ),
                    );
                }
                self.local_types.insert(*local, resolved.clone());
                self.push_scope_local(*local);
                if let Some(sub) = subpattern {
                    self.bind_pattern(sub, &resolved);
                    // The outer binding owns the whole value. A second move
                    // of one of its fields would give two owners of that field.
                    let mut inner = HashSet::new();
                    collect_pat_locals(sub, &mut inner);
                    if inner.iter().filter_map(|id| self.local_types.get(id))
                        .any(|ty| !self.copy_proven(&self.tctx.zonk(ty, true))) {
                        self.invalid_pattern(sub.span, "cannot move a non-Copy field out of an @ binding");
                    }
                }
            }
            HirPatternKind::Tuple(elems) => {
                if let Ty::Tuple(ts) = resolved {
                    self.bind_positional(pat.span, elems, ts.iter());
                } else if !elems.is_empty() || resolved != Ty::Unit {
                    if resolved != Ty::Error {
                        self.invalid_pattern(pat.span, "expected a tuple");
                    }
                    for p in elems {
                        self.bind_pattern(p, &Ty::Error);
                    }
                }
            }
            HirPatternKind::Slice(elems) => {
                let elem_ty = match resolved {
                    Ty::Array(t, _) | Ty::Slice(t) | Ty::VecList(t) => *t,
                    _ => Ty::Error,
                };
                for p in elems {
                    self.bind_pattern(p, &elem_ty);
                }
            }
            HirPatternKind::Or(alts) => {
                for a in alts {
                    self.bind_pattern(a, &resolved);
                }
            }
            HirPatternKind::Path(Resolution::Def(did), _) if self.const_types.contains_key(did) => {
                let ty = self.const_types[did].clone();
                if !matches!(ty, Ty::Int(_) | Ty::Float(_) | Ty::Bool) {
                    self.diagnostics.push(Diagnostic::error("constant patterns require a scalar value")
                        .with_code("E0301").with_primary(pat.span, "expected an integer, float or bool"));
                } else if !self.tctx.unify(&ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &ty);
                }
                self.expr_types.insert(pat.id, ty);
            }
            HirPatternKind::Path(..) | HirPatternKind::TupleStruct { .. }
            | HirPatternKind::Struct { .. } | HirPatternKind::EnumShorthand { .. } => {
                self.bind_constructor(pat, &resolved);
            }
            HirPatternKind::Literal { lit: lit @ Literal::Int { suffix, .. }, negated } => {
                let pattern_ty = suffix.as_deref().and_then(IntTy::from_suffix)
                    .map(Ty::Int).unwrap_or_else(|| self.tctx.fresh(InferKind::Int));
                if !self.tctx.unify(&pattern_ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &pattern_ty);
                }
                self.expr_types.insert(pat.id, pattern_ty);
                self.record_integer(pat.id, pat.span, lit, *negated);
            }
            HirPatternKind::Literal { lit: Literal::Float { suffix, .. }, .. } => {
                let pattern_ty = suffix.as_deref().and_then(FloatTy::from_suffix)
                    .map(Ty::Float).unwrap_or_else(|| self.tctx.fresh(InferKind::Float));
                if !self.tctx.unify(&pattern_ty, &resolved) {
                    self.type_mismatch(pat.span, &resolved, &pattern_ty);
                }
                self.expr_types.insert(pat.id, pattern_ty);
            }
            HirPatternKind::Range { start, end, .. } => {
                for bound in start.iter().chain(end) {
                    let numeric_constant = matches!(&bound.kind, HirPatternKind::Path(Resolution::Def(did), _)
                        if matches!(self.const_types.get(did), Some(Ty::Int(_) | Ty::Float(_))));
                    if numeric_constant || matches!(bound.kind, HirPatternKind::Literal { lit: Literal::Int { .. } | Literal::Float { .. }, .. }) {
                        self.bind_pattern(bound, &resolved);
                    } else {
                        self.diagnostics.push(
                            Diagnostic::error("range patterns require numeric bounds")
                                .with_code("E0301").with_primary(bound.span, "expected an integer or float"),
                        );
                    }
                }
            }
            HirPatternKind::Literal { lit: Literal::Bool(_), .. } => {
                if !self.tctx.unify(&resolved, &Ty::Bool) {
                    self.type_mismatch(pat.span, &resolved, &Ty::Bool);
                }
            }
            HirPatternKind::Literal { .. } => {}
        }
    }

    // -------------------------------------------------------------------------
    // Exclusivity, Mutable Iteration, Move, and Capability Helpers
    // -------------------------------------------------------------------------

    fn push_scope_local(&mut self, local: LocalId) {
        if let Some(name) = self.hir.local(local).map(|l| l.name.as_str()) {
            if name != "_" {
                self.in_scope_locals.push(local);
            }
        }
    }

    fn warn_v04_interpolation_braces(&mut self, literal: &str, span: Span) {
        for ident in find_interpolation_idents(literal) {
            let in_scope = self.in_scope_locals.iter().any(|&id| self.hir.local(id).is_some_and(|l| l.name == ident))
                || self.hir.constant_in_scope(span, ident);
            if in_scope {
                self.diagnostics.push(
                    Diagnostic::warning(format!(
                        "string literal contains `{{{ident}}}` matching in-scope binding `{ident}`; in edition 0.5 this will interpolate"
                    ))
                    .with_code("W0101")
                    .with_primary(span, "literal braces match an in-scope binding")
                    .with_help(format!(
                        "escape literal braces as `{{{{{ident}}}}}` to preserve literal output in edition 0.5"
                    )),
                );
            }
        }
    }

    fn record_call_edge(&mut self, callee: DefId) {
        if let Some(caller) = self.current_fn_id {
            self.fn_direct_callees.entry(caller).or_default().push(callee);
        } else if self.in_test {
            self.current_test_callees.push(callee);
        }
    }

    fn record_unavailable_cap_call(&mut self, cap: &str, span: Span) {
        if is_cap_runtime_active(cap) {
            return;
        }
        if let Some(fid) = self.current_fn_id {
            self.fn_direct_unavailable_caps
                .entry(fid)
                .or_default()
                .push((cap.to_owned(), span));
        }
    }

    fn emit_unavailable_cap_provider(&mut self, cap: &str, span: Span, detail: Option<String>) {
        let msg = detail.unwrap_or_else(|| {
            format!("no runtime provider for capability `{cap}` is available on this target yet")
        });
        let help = if builtin_cap_spec(cap).is_some() {
            format!(
                "library functions may declare `uses {{ {cap} }}`; host and deterministic providers for `{cap}` land in v0.5 T11"
            )
        } else {
            format!(
                "library functions may declare `uses {{ {cap} }}`; runtime binding of user-defined capabilities lands in v0.5 T11"
            )
        };
        self.diagnostics.push(
            Diagnostic::error(msg)
                .with_code("E0315")
                .with_primary(span, format!("unavailable capability `{cap}`"))
                .with_help(help),
        );
    }

    fn check_entry_point_caps(&mut self, caps: &[String], span: Span) {
        for cap in caps {
            if !is_cap_runtime_active(cap) {
                self.emit_unavailable_cap_provider(cap, span, None);
            }
        }
    }

    fn check_fixed_clock(&mut self, args: &[HirCallArg], span: Span) {
        let [dt] = args else {
            self.diagnostics.push(
                Diagnostic::error(format!("`Clock.Fixed` expects one delta, found {}", args.len()))
                    .with_code("E0309")
                    .with_primary(span, "expected one argument: `dt: f32`"),
            );
            for arg in args {
                self.check_expr(&arg.value, None);
            }
            return;
        };
        if dt.mode != ArgMode::Normal || dt.label.as_deref().is_some_and(|label| label != "dt") {
            self.diagnostics.push(
                Diagnostic::error("invalid argument to `Clock.Fixed`")
                    .with_code("E0309")
                    .with_primary(dt.span, "pass the delta positionally or as `dt: value`"),
            );
        }
        let expected = Ty::Float(FloatTy::F32);
        // Legacy replay fixtures spell a frozen clock as Clock.Fixed(0).
        if matches!(dt.value.kind, HirExprKind::Literal(Literal::Int { suffix: None, .. }))
            && eval_const_i64(&dt.value) == Some(0)
        {
            self.expr_types.insert(dt.value.id, expected);
            return;
        }
        let got = self.check_expr(&dt.value, Some(&expected));
        if !self.tctx.unify(&got, &expected) {
            self.type_mismatch(dt.value.span, &expected, &got);
        }
    }

    fn check_capability_call(
        &mut self,
        cap_name: &str,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        if let Some(cdef) = self.hir.capabilities.get(cap_name) {
            if let Some(&oid) = cdef.ops.get(method) {
                self.require_capabilities(&[cap_name.to_owned()], call_span);
                self.record_unavailable_cap_call(cap_name, call_span);
                let Some(sig) = self.fn_sigs.get(&oid).cloned() else {
                    for a in args {
                        let _ = self.check_expr(&a.value, None);
                    }
                    return Ty::Error;
                };
                if args.len() != sig.params.len() {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "`{cap_name}.{method}` expects {} argument(s), found {}",
                            sig.params.len(),
                            args.len()
                        ))
                        .with_code("E0309")
                        .with_primary(call_span, "incorrect argument count"),
                    );
                }
                for (i, a) in args.iter().enumerate() {
                    let expected = sig.params.get(i).map(|(_, _, ty, _, _)| ty);
                    let got = self.check_expr(&a.value, expected);
                    if let Some(exp) = expected {
                        if !self.tctx.unify_coerce(&got, exp) {
                            self.type_mismatch(a.span, exp, &got);
                        }
                    }
                }
                return sig.ret;
            }
            let mut ops: Vec<&str> = cdef.ops.keys().map(String::as_str).collect();
            ops.sort_unstable();
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(cap_name, method, &ops, &[], call_span, false);
            return Ty::Error;
        }

        let Some(spec) = builtin_cap_spec(cap_name) else {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(cap_name, method, &[], &[], call_span, false);
            return Ty::Error;
        };

        if cap_name == "Gpu" && matches!(method, "workgroup_barrier" | "storage_barrier") {
            if self.current_gpu_stage != Some(slime_hir::GpuStage::Compute) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "`Gpu.{method}()` is only legal inside `@gpu(compute)` functions"
                    ))
                    .with_code("E0331")
                    .with_primary(call_span, "barrier outside compute shader"),
                );
            }
            if !args.is_empty() {
                self.diagnostics.push(
                    Diagnostic::error(format!("`Gpu.{method}()` takes no arguments"))
                        .with_code("E0309")
                        .with_primary(call_span, "expected 0 arguments"),
                );
            }
            return Ty::Unit;
        }

        if (cap_name, method) == ("Clock", "Fixed") {
            self.check_fixed_clock(args, call_span);
            return Ty::Capability(cap_name.to_owned());
        }
        if spec.provider_ctors.contains(&method) {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::Capability(cap_name.to_owned());
        }

        if !spec.methods.contains(&method) {
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            self.emit_unknown_cap_op(
                cap_name,
                method,
                spec.methods,
                spec.provider_ctors,
                call_span,
                false,
            );
            return Ty::Error;
        }

        self.require_capabilities(&[cap_name.to_owned()], call_span);
        self.record_unavailable_cap_call(cap_name, call_span);
        if (cap_name, method) == ("Net", "wait") {
            return self.check_net_wait_call(args, call_span);
        }
        if let Some(ret) = self.check_table_cap_call(cap_name, method, args, call_span) {
            return ret;
        }
        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        match (cap_name, method) {
            ("Input", "pressed" | "held" | "released") => Ty::Bool,
            ("Gpu", "draw_instanced" | "dispatch") => Ty::Unit,
            _ => Ty::Error,
        }
    }

    fn check_net_wait_call(&mut self, args: &[HirCallArg], call_span: Span) -> Ty {
        let elem = Box::new(self.tctx.fresh(InferKind::General));
        if args.len() != 4 {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "`Net.wait` expects 4 argument(s), found {}",
                    args.len()
                ))
                .with_code("E0309")
                .with_primary(call_span, "incorrect argument count"),
            );
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return Ty::WaitEvent(elem);
        }
        let expected = [
            Ty::BuiltinHandle(crate::ty::HandleKind::TcpListener),
            Ty::VecList(Box::new(Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream))),
            Ty::Chan(elem.clone()),
            Ty::Int(IntTy::U64),
        ];
        for (a, want) in args.iter().zip(expected.iter()) {
            let got = self.check_expr(&a.value, Some(want));
            if !self.tctx.unify_coerce(&got, want) {
                self.type_mismatch(a.span, want, &got);
            }
        }
        Ty::WaitEvent(elem)
    }

    fn check_builtin_enum_ctor(
        &mut self,
        inner: &Ty,
        method: &str,
        args: &[HirCallArg],
        expected: Option<&Ty>,
        call_span: Span,
    ) -> Option<Ty> {
        let mk = |this: &mut Self, wrap: fn(Box<Ty>) -> Ty, fallback: Option<&Ty>| -> Ty {
            let elem = match fallback.map(|e| this.tctx.resolve(e)) {
                Some(Ty::RecvState(e))
                | Some(Ty::SendOwnedResult(e))
                | Some(Ty::RecvWaitResult(e))
                | Some(Ty::SendWaitResult(e))
                | Some(Ty::WaitEvent(e)) => *e,
                _ => this.tctx.fresh(InferKind::General),
            };
            if let Some(a) = args.first() {
                let got = this.check_expr(&a.value, Some(&elem));
                if !this.tctx.unify_coerce(&got, &elem) {
                    this.type_mismatch(a.span, &elem, &got);
                }
                this.mark_moved_if_non_copy(&a.value, &elem);
            }
            wrap(Box::new(elem))
        };
        match (inner, method) {
            (Ty::RecvState(_), "Item") if args.len() == 1 => Some(mk(self, Ty::RecvState, expected)),
            (Ty::SendOwnedResult(_), "Full" | "Closed") if args.len() == 1 => {
                Some(mk(self, Ty::SendOwnedResult, expected))
            }
            (Ty::RecvWaitResult(_), "Item") if args.len() == 1 => {
                Some(mk(self, Ty::RecvWaitResult, expected))
            }
            (Ty::SendWaitResult(_), "Closed" | "TimedOut" | "Cancelled") if args.len() == 1 => {
                Some(mk(self, Ty::SendWaitResult, expected))
            }
            (Ty::WaitEvent(_), "Message") if args.len() == 1 => {
                Some(mk(self, Ty::WaitEvent, expected))
            }
            (Ty::WaitEvent(_), "Visitor" | "Ready") if args.len() == 1 => {
                let elem = match expected.map(|e| self.tctx.resolve(e)) {
                    Some(Ty::WaitEvent(e)) => *e,
                    _ => self.tctx.fresh(InferKind::General),
                };
                let payload_ty = if method == "Visitor" {
                    Ty::BuiltinHandle(crate::ty::HandleKind::TcpStream)
                } else {
                    Ty::VecList(Box::new(Ty::Int(IntTy::Usize)))
                };
                let a = &args[0];
                let got = self.check_expr(&a.value, Some(&payload_ty));
                if !self.tctx.unify_coerce(&got, &payload_ty) {
                    self.type_mismatch(a.span, &payload_ty, &got);
                }
                self.mark_moved_if_non_copy(&a.value, &payload_ty);
                Some(Ty::WaitEvent(Box::new(elem)))
            }
            _ => {
                let _ = call_span;
                None
            }
        }
    }

    fn check_builtin_handle_method(
        &mut self,
        base: &HirExpr,
        hk: crate::ty::HandleKind,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Ty {
        self.module_has_linear = true;
        self.require_capabilities(&[hk.cap().to_owned()], call_span);
        let Some(ret) = self.check_table_handle_method(hk, method, args, call_span) else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "unknown method `{method}` (or wrong argument count {}) on handle `{}`",
                    args.len(),
                    hk.name()
                ))
                .with_code("E0310")
                .with_primary(call_span, "unsupported handle operation"),
            );
            return Ty::Error;
        };
        if hk.is_consuming_method(method) {
            self.mark_moved_if_non_copy(base, &Ty::BuiltinHandle(hk));
        }
        ret
    }

    fn emit_unknown_cap_op(
        &mut self,
        cap_name: &str,
        member: &str,
        methods: &[&str],
        providers: &[&str],
        span: Span,
        is_field: bool,
    ) {
        let mut msg = if is_field {
            format!("unknown provider `{member}` on capability `{cap_name}`")
        } else if methods.is_empty() && builtin_cap_spec(cap_name).is_some() {
            format!(
                "unknown operation `{member}` on capability `{cap_name}` (no built-in operations are defined for this capability)"
            )
        } else {
            format!("unknown operation `{member}` on capability `{cap_name}`")
        };
        if !methods.is_empty() {
            msg.push_str(&format!("; valid operations: {}", methods.join(", ")));
        } else if !providers.is_empty() {
            msg.push_str(&format!("; valid providers: {}", providers.join(", ")));
        }

        let primary_label = if is_field {
            "unknown capability provider"
        } else {
            "unknown capability operation"
        };
        let candidates = if is_field {
            if providers.is_empty() { methods } else { providers }
        } else if methods.is_empty() {
            providers
        } else {
            methods
        };
        let help = if !is_field && cap_name == "Env" && matches!(member, "get" | "var") {
            "to read environment variables, use `Process.env(\"NAME\")` (with `uses { Process }`)"
                .to_owned()
        } else if !is_field && methods.is_empty() && !providers.is_empty() {
            format!(
                "`{cap_name}.{}` is a provider. Binding it does not add methods.",
                providers[0]
            )
        } else if let Some((best, dist)) = nearest_match(member, candidates) {
            let max_len = member.chars().count().max(best.chars().count());
            let prefix = if dist <= 3 || dist * 2 <= max_len {
                format!("did you mean `{cap_name}.{best}`?")
            } else {
                format!("nearest valid member: `{cap_name}.{best}`")
            };
            if !methods.is_empty() && !providers.is_empty() {
                // The closest spelling can be a poor match. Make each
                // alternative usable without guessing its qualifier.
                let qualify = |names: &[&str]| names.iter()
                    .map(|name| format!("{cap_name}.{name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{prefix} (operations: {}; providers: {})",
                    qualify(methods),
                    qualify(providers)
                )
            } else {
                prefix
            }
        } else {
            format!("declare `capability {cap_name} {{ fn {member}(...) }}` for custom operations")
        };
        self.diagnostics.push(
            Diagnostic::error(msg)
                .with_code("E0310")
                .with_primary(span, primary_label)
                .with_help(help),
        );
    }

    fn callee_caps(&self, def_id: DefId, declared: &[String]) -> Vec<String> {
        let mut caps: Vec<String> = declared.to_vec();
        if self.hir.fns.get(&def_id).is_some_and(|f| !f.vis.is_pub()) {
            if let Some(inf) = self.inferred_caps.get(&def_id) {
                for c in inf {
                    if !caps.iter().any(|d| d == c) {
                        caps.push(c.clone());
                    }
                }
            }
        }
        caps
    }

    fn require_callee_caps(&mut self, def_id: DefId, declared: &[String], span: Span) {
        self.require_call_caps(&self.callee_caps(def_id, declared), span, Some(def_id));
    }

    fn require_capabilities(&mut self, required: &[String], span: Span) {
        self.require_call_caps(required, span, None);
    }

    fn require_call_caps(&mut self, required: &[String], span: Span, callee: Option<DefId>) {
        for cap in required {
            if !self.active_caps.contains(cap) {
                if !self.in_step {
                    if let Some(fid) = self.current_fn_id {
                        if let Some(f) = self.hir.fns.get(&fid) {
                            if f.vis.is_pub() || f.attrs.export.is_some() {
                                let mut diag = t11::missing_pub_cap_diagnostic(f, cap, span);
                                if let Some(path) = callee.and_then(|id| {
                                    t11::requirement_path(self.hir, id, cap)
                                }) {
                                    diag = diag.with_help(format!(
                                        "capability path for `{cap}` from the public boundary is {} -> {path}",
                                        f.name
                                    ));
                                }
                                self.diagnostics.push(diag);
                                continue;
                            }
                        }
                    }
                }
                let msg = if self.in_step {
                    format!("`@step` function cannot call operation requiring capability `{cap}`")
                } else {
                    format!("missing capability `{cap}` required by this call")
                };
                self.diagnostics.push(
                    Diagnostic::error(msg)
                        .with_code("E0315")
                        .with_primary(span, format!("requires capability `{cap}`"))
                        .with_help(format!(
                            "add `uses {{ {cap} }}` to the enclosing function or wrap the call in `with {{ ... }} {{ ... }}`"
                        )),
                );
            } else if self.in_entry_point && !is_cap_runtime_active(cap) {
                self.emit_unavailable_cap_provider(cap, span, None);
            }
        }
    }

    fn check_exclusivity_in_args(&mut self, args: &[HirCallArg]) {
        type ArgPlace = (usize, ArgMode, PlacePath, Option<Vec<String>>, Span);
        type ClosureCaps = (usize, Vec<(LocalId, Span)>, Vec<(LocalId, Span)>);
        let mut places: Vec<ArgPlace> = Vec::new();
        let mut closure_caps: Vec<ClosureCaps> = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if let Some((place, col_fields)) = self.extract_place_path_and_cols(&a.value) {
                places.push((i, a.mode, place, col_fields, a.span));
            }
            if let HirExprKind::Closure { params, body, .. } = &a.value.kind {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut mut_caps);
                if !caps.is_empty() || !mut_caps.is_empty() {
                    closure_caps.push((i, caps, mut_caps));
                }
            } else if let HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } = &a.value.kind
            {
                if segments.len() == 1 {
                    if let Some((caps, mut_caps)) = self.closure_captures.get(lid) {
                        if !caps.is_empty() || !mut_caps.is_empty() {
                            closure_caps.push((i, caps.clone(), mut_caps.clone()));
                        }
                    }
                }
            }
        }
        for i in 0..places.len() {
            let (idx_i, mode_i, ref p_i, ref fi, span_i) = places[i];
            if mode_i != ArgMode::Mut {
                continue;
            }
            let mut reported = false;
            for (idx_j, _, ref p_j, ref fj, span_j) in &places {
                if idx_i == *idx_j {
                    continue;
                }
                // Scalar and vector arguments are evaluated into values before
                // the exclusive call loan begins. They retain no alias.
                let aliased_views = p_i.root != p_j.root && self.views_alias(p_i.root, p_j.root);
                let col_overlap = col_name_sets_overlap(
                    self.effective_col_fields(p_i.root, fi.as_deref()),
                    self.effective_col_fields(p_j.root, fj.as_deref()),
                );
                let same_place_overlap = if fi.is_some() || fj.is_some() {
                    p_i.root == p_j.root && p_i.projs == p_j.projs && col_overlap
                } else {
                    p_i.overlaps(p_j)
                };
                if same_place_overlap || (aliased_views && col_overlap) {
                    let value = &args[*idx_j].value;
                    if args[*idx_j].mode != ArgMode::Mut
                        && matches!(value.kind, HirExprKind::Path { .. } | HirExprKind::Field { .. } | HirExprKind::Index { .. }) {
                        let value_ty = self.check_expr(value, None);
                        if matches!(self.tctx.resolve(&value_ty),
                            Ty::Bool | Ty::Char | Ty::Int(_) | Ty::Float(_) | Ty::Vec(_, _) | Ty::Mat(_)) {
                            continue;
                        }
                    }
                    let pi_s = p_i.display(self.hir);
                    let pj_s = p_j.display(self.hir);
                    let help = if p_i.has_dynamic_index() || p_j.has_dynamic_index() {
                        "split the slice into disjoint views with `split_at_mut(mid)`, use `for_each_pair_mut` on a table, or copy scalar elements into temporaries"
                    } else {
                        "split disjoint struct fields or copy scalar values into temporaries before the call"
                    };
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutable access to `{pi_s}` overlaps with `{pj_s}`"
                        ))
                        .with_code("E0404")
                        .with_primary(span_i, "exclusive mutable access here")
                        .with_secondary(*span_j, "conflicting access in the same call")
                        .with_help(help),
                    );
                    reported = true;
                    break;
                }
            }
            if reported {
                continue;
            }
            for (idx_c, caps, _) in &closure_caps {
                if idx_i == *idx_c {
                    continue;
                }
                if let Some(&(cap_lid, cap_span)) =
                    caps.iter().find(|(lid, _)| self.views_alias(p_i.root, *lid))
                {
                    let pi_s = p_i.display(self.hir);
                    let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutable access to `{pi_s}` conflicts with closure capture of `{cap_name}`"
                        ))
                        .with_code("E0404")
                        .with_primary(span_i, "exclusive mutable access here")
                        .with_secondary(cap_span, format!("`{cap_name}` captured inside closure here"))
                        .with_help("copy needed scalar values into temporaries before the closure, or pass disjoint fields"),
                    );
                    break;
                }
            }
        }
        // Check closures that mutably capture an outer binding against any other argument
        // (including scalar reads) or another closure capturing the same/aliased binding.
        for (idx_c, _, mut_caps) in &closure_caps {
            for &(cap_lid, cap_span) in mut_caps {
                let mut conflicted = false;
                for (idx_j, _, ref p_j, _, span_j) in &places {
                    if *idx_c == *idx_j {
                        continue;
                    }
                    if self.views_alias(p_j.root, cap_lid) {
                        let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                        let pj_s = p_j.display(self.hir);
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: mutable closure capture of `{cap_name}` conflicts with `{pj_s}`"
                            ))
                            .with_code("E0404")
                            .with_primary(cap_span, format!("`{cap_name}` mutably captured inside closure here"))
                            .with_secondary(*span_j, "conflicting access in the same call")
                            .with_help("copy scalar values into a temporary before the call instead of reading the mutated local"),
                        );
                        conflicted = true;
                        break;
                    }
                }
                if conflicted {
                    continue;
                }
                for (idx_c2, caps2, _) in &closure_caps {
                    if *idx_c == *idx_c2 {
                        continue;
                    }
                    if let Some(&(_, span2)) =
                        caps2.iter().find(|(lid, _)| self.views_alias(cap_lid, *lid))
                    {
                        let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: mutable closure capture of `{cap_name}` conflicts with another closure capturing `{cap_name}`"
                            ))
                            .with_code("E0404")
                            .with_primary(cap_span, format!("`{cap_name}` mutably captured here"))
                            .with_secondary(span2, format!("`{cap_name}` also captured here"))
                            .with_help("avoid capturing the same mutable binding in multiple closures in one call"),
                        );
                        break;
                    }
                }
            }
        }
    }

    fn check_receiver_mut_exclusivity(
        &mut self,
        base: &HirExpr,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        let Some(base_place) = self.extract_place_path(base) else {
            return;
        };
        for a in args {
            if let Some(arg_place) = self.extract_place_path(&a.value) {
                if base_place.overlaps(&arg_place)
                    || (base_place.root != arg_place.root && self.views_alias(base_place.root, arg_place.root))
                {
                    let bs = base_place.display(self.hir);
                    let as_s = arg_place.display(self.hir);
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutating receiver `{bs}` overlaps with argument `{as_s}`"
                        ))
                        .with_code("E0404")
                        .with_primary(call_span, "exclusive mutable receiver access here")
                        .with_secondary(a.span, "conflicting argument overlaps receiver")
                        .with_help("copy needed values into temporaries or split disjoint fields before the method call"),
                    );
                    return;
                }
            }
            if let HirExprKind::Closure { params, body, .. } = &a.value.kind {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                if let Some(&(_, cap_span)) =
                    caps.iter().find(|(lid, _)| self.views_alias(base_place.root, *lid))
                {
                    let bs = base_place.display(self.hir);
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "Law of Exclusivity violation: mutating receiver `{bs}` conflicts with closure capture"
                        ))
                        .with_code("E0404")
                        .with_primary(call_span, "exclusive mutable receiver access here")
                        .with_secondary(cap_span, "receiver captured inside closure here")
                        .with_help("copy scalar values before calling this mutating method, or use `retain_mut`/`for_each_pair_mut`"),
                    );
                    return;
                }
            } else if let HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } = &a.value.kind
            {
                if segments.len() == 1 {
                    if let Some((caps, _)) = self.closure_captures.get(lid) {
                        if let Some(&(_, cap_span)) =
                            caps.iter().find(|(cap_lid, _)| self.views_alias(base_place.root, *cap_lid))
                        {
                            let bs = base_place.display(self.hir);
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "Law of Exclusivity violation: mutating receiver `{bs}` conflicts with closure capture"
                                ))
                                .with_code("E0404")
                                .with_primary(call_span, "exclusive mutable receiver access here")
                                .with_secondary(cap_span, "receiver captured inside closure here")
                                .with_help("copy scalar values before calling this mutating method, or use `retain_mut`/`for_each_pair_mut`"),
                            );
                            return;
                        }
                    }
                }
            }
        }
    }

    fn emit_ambiguous_trait_method(
        &mut self,
        target_def: DefId,
        method: &str,
        method_span: Span,
        cands: &[slime_hir::TraitMethodCandidate],
    ) {
        let target_name = self
            .hir
            .def(target_def)
            .map(|d| d.name.as_str())
            .unwrap_or("?");
        let mut diag = Diagnostic::error(format!(
            "ambiguous method `{method}` on type `{target_name}`: multiple trait implementations apply"
        ))
        .with_code("E0317")
        .with_primary(method_span, "ambiguous method call");
        for cand in cands {
            let tname = self
                .hir
                .def(cand.trait_id)
                .map(|d| d.name.as_str())
                .unwrap_or("?");
            diag = diag.with_secondary(
                cand.span,
                format!("candidate implementation from trait `{tname}`"),
            );
        }
        diag = diag.with_help(format!(
            "disambiguate by adding an inherent method on `{target_name}` or using a trait-bounded helper function"
        ));
        self.diagnostics.push(diag);
    }

    fn copy_proven(&self, ty: &Ty) -> bool {
        match ty {
            // Built-in Ord currently admits only integer and boolean keys.
            Ty::TypeParam(index, _) => self.active_type_param_bounds.get(index).is_some_and(|bounds| {
                bounds.iter().any(|(id, name, _)| id.is_none() && matches!(name.as_str(), "Copy" | "Ord"))
            }),
            _ => ty.is_copy(self.hir),
        }
    }

    fn expand_trait_bounds(
        &self,
        bounds: &[(Option<DefId>, String, Span)],
    ) -> Vec<(Option<DefId>, String, Span)> {
        let mut out = bounds.to_vec();
        let mut seen: HashSet<DefId> = bounds.iter().filter_map(|(id, _, _)| *id).collect();
        let mut cursor = 0usize;
        while cursor < out.len() {
            let (tid_opt, _, bound_span) = out[cursor].clone();
            cursor += 1;
            let Some(tid) = tid_opt else { continue };
            let Some(tr) = self.hir.traits.get(&tid) else {
                continue;
            };
            for super_name in &tr.supertraits {
                if let Some(&sid) = self
                    .hir
                    .symbols
                    .get(super_name)
                    .filter(|id| self.hir.traits.contains_key(id))
                {
                    if seen.insert(sid) {
                        out.push((Some(sid), super_name.clone(), bound_span));
                    }
                }
            }
        }
        out
    }

    fn resolve_type_param_trait_method(
        &mut self,
        tp_idx: u32,
        tp_name: &str,
        method: &str,
        method_span: Span,
        args: &[HirCallArg],
    ) -> Option<(DefId, DefId)> {
        let raw_bounds = self
            .active_type_param_bounds
            .get(&tp_idx)
            .cloned()
            .unwrap_or_default();
        let bounds = self.expand_trait_bounds(&raw_bounds);
        let mut matches: Vec<(DefId, String, DefId, Span)> = Vec::new();
        for (tid_opt, tname, _) in &bounds {
            if let Some(tid) = tid_opt {
                if let Some(tr) = self.hir.traits.get(tid) {
                    for &mid in &tr.methods {
                        if let Some(mfn) = self.hir.fns.get(&mid) {
                            if mfn.name == method && !matches.iter().any(|m| m.0 == *tid && m.2 == mid) {
                                matches.push((*tid, tname.clone(), mid, mfn.span));
                            }
                        }
                    }
                }
            }
        }
        if matches.len() > 1 {
            let mut diag = Diagnostic::error(format!(
                "ambiguous method `{method}` on bounded type parameter `{tp_name}`"
            ))
            .with_code("E0317")
            .with_primary(method_span, "multiple trait bounds provide this method");
            for (_, tname, _, sp) in &matches {
                diag = diag.with_secondary(*sp, format!("candidate from trait `{tname}`"));
            }
            diag = diag.with_help(
                "separate the conflicting trait bounds or introduce a delegating helper",
            );
            self.diagnostics.push(diag);
            for a in args {
                let _ = self.check_expr(&a.value, None);
            }
            return None;
        }
        if let Some(&(tid, _, mid, _)) = matches.first() {
            return Some((tid, mid));
        }
        for a in args {
            let _ = self.check_expr(&a.value, None);
        }
        self.diagnostics.push(
            Diagnostic::error(format!(
                "no method `{method}` found for bounded type parameter `{tp_name}`"
            ))
            .with_code("E0310")
            .with_primary(method_span, "method not found in trait bounds"),
        );
        None
    }

    // Aliases may get their type from the body's final expression. Check them
    // before leaving the caller's scope so its own trait bounds still apply.
    fn check_function_value_bounds(&mut self) {
        for (id, callee, span, name) in std::mem::take(&mut self.bounded_function_values) {
            let bounds = self.fn_sigs[&callee].generic_bounds.clone();
            let args = self.call_type_args[&id].clone();
            self.verify_trait_bounds(&name, &bounds, &args, span);
        }
    }

    fn verify_trait_bounds(
        &mut self,
        callee_name: &str,
        generic_bounds: &[Vec<(Option<DefId>, String, Span)>],
        g_vars: &[Ty],
        call_span: Span,
    ) {
        for (i, bounds) in generic_bounds.iter().enumerate() {
            let Some(raw_ty) = g_vars.get(i) else {
                continue;
            };
            let concrete = self.tctx.zonk(raw_ty, true);
            if matches!(concrete, Ty::Error | Ty::Never | Ty::Infer(_)) {
                continue;
            }
            for (tid_opt, trait_name, bound_span) in bounds {
                let builtin_ord = tid_opt.is_none() && trait_name == "Ord";
                let builtin_copy = tid_opt.is_none() && trait_name == "Copy";
                if tid_opt.is_none() && !builtin_ord && !builtin_copy {
                    continue;
                }
                let satisfied = match &concrete {
                    _ if builtin_copy => self.copy_proven(&concrete),
                    Ty::TypeParam(tp_idx, _) => self
                        .active_type_param_bounds
                        .get(tp_idx)
                        .is_some_and(|bounds| {
                            self.expand_trait_bounds(bounds)
                                .iter()
                                .any(|(id, name, _)| id == tid_opt && name == trait_name)
                        }),
                    // NaN means a floating-point key does not define a total order.
                    _ if builtin_ord => matches!(concrete, Ty::Int(_) | Ty::Bool),
                    Ty::Named(target_def, _) => tid_opt.is_some_and(|tid| {
                        self.hir.trait_impls_by_pair.contains_key(&(*target_def, tid))
                    }),
                    Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Str => matches!(
                        trait_name.as_str(),
                        "Ord" | "Eq" | "Copy" | "Clone" | "Hash" | "Default"
                    ),
                    _ => false,
                };
                if !satisfied {
                    let ty_disp = concrete.display(self.hir);
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "type `{ty_disp}` does not satisfy trait bound `{trait_name}` required by `{callee_name}`"
                        ))
                        .with_code("E0318")
                        .with_primary(call_span, format!("`{ty_disp}` does not implement `{trait_name}`"))
                        .with_secondary(*bound_span, format!("bound `{trait_name}` required here"))
                        .with_help(if builtin_ord {
                            "use an integer or bool key with a total order, or propagate the Ord bound".to_owned()
                        } else if builtin_copy {
                            "use a Copy value or propagate the Copy bound".to_owned()
                        } else {
                            format!("implement `impl {trait_name} for {ty_disp} {{ ... }}`")
                        }),
                    );
                }
            }
        }
    }

    /// Record the loans carried by values written into a storage receiver.
    fn record_stored_view_into(&mut self, dest: &HirExpr, value: &HirExpr, span: Span) {
        let places = views::storage_place_paths(
            self.hir,
            dest,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in places {
            self.record_stored_view_place(place, value, span);
        }
    }

    fn record_stored_view_place(
        &mut self,
        place: PlacePath,
        value: &HirExpr,
        span: Span,
    ) {
        let root = place.root;
        let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
        if !views::type_stores_view_loans(self.hir, &root_ty) {
            return;
        }
        let value_raw = self.expr_types.get(&value.id).cloned().unwrap_or(Ty::Error);
        let value_ty = self.tctx.zonk(&value_raw, true);
        let value_has_view = views::contains_return_view_in(self.hir, &value_ty);
        if !value_has_view
            && (value_ty.is_copy(self.hir) || matches!(value_ty, Ty::Error | Ty::Never))
        {
            return;
        }
        let roots = self.view_sources(value);
        let static_view = roots.is_empty() && self.is_static_view_expr(value);
        if roots.is_empty() && !static_view {
            return;
        }
        if self.current_fn_params.contains(&root) && !roots.is_empty() {
            let dest_name = self.hir.local(root).map_or("?", |l| l.name.as_str());
            let mut reported = HashSet::new();
            for source in &roots {
                let source_root = source.root;
                if !reported.insert(source_root) {
                    continue;
                }
                let allowed = self
                    .current_fn_id
                    .and_then(|fid| self.hir.fns.get(&fid))
                    .and_then(|f| f.params.iter().find(|p| p.local == source_root))
                    .is_some_and(|p| {
                        let ty = self
                            .local_types
                            .get(&source_root)
                            .cloned()
                            .unwrap_or(Ty::Error);
                        let ty = self.tctx.zonk(&ty, true);
                        p.mode != ParamMode::Take
                            && (p.mode == ParamMode::Mut
                                || views::contains_return_view_in(self.hir, &ty)
                                || !ty.is_copy(self.hir))
                    });
                if !allowed {
                    let source_name = self
                        .hir
                        .local(source_root)
                        .map_or("?", |l| l.name.as_str());
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "borrowed view stored through parameter `{dest_name}` outlives `{source_name}`"
                        ))
                        .with_code("E0409")
                        .with_primary(span, "stored view cannot outlive its owner")
                        .with_help("accept the owner as a parameter that outlives the call, or store an owned copy"),
                    );
                }
            }
        }
        let has_fields = self
            .borrowed_views
            .get(&root)
            .is_some_and(|v| !v.fields.is_empty());
        if has_fields {
            let snapshot = self.borrowed_views[&root].clone();
            self.view_branches.changing(root, &snapshot);
            if let Some(view) = self.borrowed_views.get_mut(&root) {
                for field in &mut view.fields {
                    if view_fields::overlaps(&field.path, &place.projs) {
                        for src in &roots {
                            if !field.sources.contains(src) {
                                field.sources.push(src.clone());
                            }
                        }
                    }
                }
                view.refresh_sources();
            }
        } else {
            let view = self.borrowed_views.entry(root).or_default();
            self.view_branches.changing(root, view);
            for src in &roots {
                if !view.sources.contains(src) {
                    view.sources.push(src.clone());
                }
            }
        }
        self.view_loops
            .record(root, &place.projs, value, &self.local_types);
    }

    /// A closure that mutably captures a view-storing container may store a
    /// view argument into it. The call signature is a mutable receiver.
    fn record_closure_call_storage(
        &mut self,
        callee: &HirExpr,
        args: &[HirCallArg],
        span: Span,
    ) {
        let mut caps: Vec<LocalId> = Vec::new();
        match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Local(clid),
                ..
            } => {
                if let Some((_, mut_caps)) = self.closure_captures.get(clid) {
                    for (lid, _) in mut_caps {
                        if !caps.contains(lid) {
                            caps.push(*lid);
                        }
                    }
                }
            }
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut free = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut free);
                for (lid, _) in free {
                    if !caps.contains(&lid) {
                        caps.push(lid);
                    }
                }
            }
            _ => {}
        }
        for cap in caps {
            let root_ty = self.local_types.get(&cap).cloned().unwrap_or(Ty::Error);
            if !views::type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            for arg in args {
                let ty = self.expr_types.get(&arg.value.id).cloned().unwrap_or(Ty::Error);
                let has_view = views::contains_return_view_in(self.hir, &ty);
                if !has_view && (ty.is_copy(self.hir) || matches!(ty, Ty::Error | Ty::Never)) {
                    continue;
                }
                self.record_stored_view_place(PlacePath::local(cap), &arg.value, span);
            }
        }
    }

    fn clear_stored_view_place(&mut self, dest: &HirExpr) {
        if self.view_loops.active || self.closure_depth > 0 {
            return;
        }
        let places = views::storage_place_paths(
            self.hir,
            dest,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        );
        for place in places {
            let root = place.root;
            let root_ty = self.local_types.get(&root).cloned().unwrap_or(Ty::Error);
            if !views::type_stores_view_loans(self.hir, &root_ty) {
                continue;
            }
            let has_fields = self
                .borrowed_views
                .get(&root)
                .is_some_and(|v| !v.fields.is_empty());
            if has_fields {
                let snapshot = self.borrowed_views[&root].clone();
                self.view_branches.changing(root, &snapshot);
                if let Some(view) = self.borrowed_views.get_mut(&root) {
                    for field in &mut view.fields {
                        if view_fields::overlaps(&field.path, &place.projs) {
                            field.sources.clear();
                            field.invalidated_at = None;
                        }
                    }
                    view.refresh_sources();
                }
            } else {
                let view = self.borrowed_views.entry(root).or_default();
                self.view_branches.changing(root, view);
                view.sources.clear();
                view.invalidated_at = None;
            }
        }
    }

    /// Apply the signature-derived storage rule to a built-in collection step.
    pub(super) fn record_builtin_storage(
        &mut self,
        base: &HirExpr,
        receiver_ty: &Ty,
        method: &str,
        args: &[HirCallArg],
        span: Span,
    ) {
        if method == "clear" {
            self.clear_stored_view_place(base);
        }
        for idx in views::builtin_stored_args(receiver_ty, method, args.len()) {
            let arg = &args[idx];
            let ty = self
                .expr_types
                .get(&arg.value.id)
                .cloned()
                .unwrap_or(Ty::Error);
            self.record_move(&arg.value, &ty);
            self.record_stored_view_into(base, &arg.value, span);
        }
        let entry_opt = match receiver_ty {
            Ty::View(inner) | Ty::MutView(inner) => Some(inner.as_ref()),
            other => Some(other),
        };
        if method == "or_insert_with"
            && matches!(entry_opt, Some(Ty::MapEntry(..)))
        {
            if let Some(arg) = args.first() {
                if let HirExprKind::Closure { body, .. } = &arg.value.kind {
                    self.record_stored_view_into(base, body, span);
                }
            }
        }
    }

    fn invalidate_borrowed_views(&mut self, owner: LocalId, mut_span: Span) {
        self.invalidate_borrowed_views_for(&PlacePath::local(owner), None, mut_span);
    }

    fn invalidate_place_views(
        &mut self,
        root: LocalId,
        target: &HirExpr,
        columns: Option<&[String]>,
        span: Span,
    ) {
        let place = self.extract_place_path(target).unwrap_or_else(|| PlacePath::local(root));
        self.invalidate_borrowed_views_for(&place, columns, span);
    }

    fn invalidate_borrowed_views_for(
        &mut self,
        place: &PlacePath,
        mut_fields: Option<&[String]>,
        mut_span: Span,
    ) {
        self.check_task_write(place, mut_span);
        for (&holder, info) in &mut self.borrowed_views {
            if (info.invalidated_at.is_none() || !info.fields.is_empty())
                && info.sources.iter().any(|source| source.overlaps(place))
                && col_name_sets_overlap(info.col_fields.as_deref(), mut_fields)
            {
                self.view_branches.changing(holder, info);
                for field in &mut info.fields {
                    if field.sources.iter().any(|source| source.overlaps(place)) {
                        field.invalidated_at.get_or_insert((place.root, mut_span));
                    }
                }
                info.invalidated_at.get_or_insert((place.root, mut_span));
            }
        }
    }

    fn resolve_struct_field_ty(&self, elem: &Ty, field: &str) -> Option<Ty> {
        let Ty::Named(def_id, type_args) = self.tctx.resolve(elem) else {
            return None;
        };
        let s = self.hir.structs.get(&def_id)?;
        let f = s.fields.iter().find(|f| f.name == field)?;
        Some(subst_ty(&self.lower_hir_type(&f.ty), &type_args))
    }

    fn validate_columns_view_fields(&mut self, elem: &Ty, fields: &[String], span: Span) {
        if fields.is_empty() {
            self.diagnostics.push(
                Diagnostic::error("column projection requires at least one field")
                    .with_code("E0302")
                    .with_primary(span, "empty column projection"),
            );
            return;
        }
        let resolved = self.tctx.resolve(elem);
        let struct_fields: Option<Vec<String>> = match resolved {
            Ty::Named(def_id, _) => self
                .hir
                .structs
                .get(&def_id)
                .map(|s| s.fields.iter().map(|f| f.name.clone()).collect()),
            Ty::Error | Ty::Infer(_) | Ty::TypeParam(..) => return,
            _ => None,
        };
        let Some(struct_fields) = struct_fields else {
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "column projection requires a struct element type, found `{}`",
                    resolved.display(self.hir)
                ))
                .with_code("E0304")
                .with_primary(span, "not a struct"),
            );
            return;
        };
        let mut seen = HashSet::new();
        for f in fields {
            if !struct_fields.iter().any(|sf| sf == f) {
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "struct `{}` has no field `{f}`",
                        resolved.display(self.hir)
                    ))
                    .with_code("E0306")
                    .with_primary(span, "unknown column field"),
                );
            } else if !seen.insert(f.as_str()) {
                self.diagnostics.push(
                    Diagnostic::error(format!("duplicate column `{f}` in projection"))
                        .with_code("E0302")
                        .with_primary(span, "column projected more than once"),
                );
            }
        }
    }

    fn columns_or_table_conv_method(
        &mut self,
        base: &HirExpr,
        resolved: &Ty,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) -> Option<Ty> {
        let usize_ty = Ty::Int(IntTy::Usize);
        match (resolved, method) {
            (Ty::Table(elem), "into_columns") => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("into_columns expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "unexpected argument"),
                    );
                }
                self.mark_moved_if_non_copy(base, resolved);
                if let Some(owner) = self.place_root_local(base) {
                    self.invalidate_place_views(owner, base, None, call_span);
                }
                Some(Ty::Columns(elem.clone()))
            }
            (Ty::Columns(_) | Ty::ColumnsView { .. }, "len") => Some(usize_ty),
            (Ty::Columns(_), "capacity") => Some(usize_ty),
            (Ty::Columns(_) | Ty::ColumnsView { .. }, "is_empty") => Some(Ty::Bool),
            (Ty::Columns(_), "reserve") => {
                for a in args {
                    let _ = self.check_expr(&a.value, Some(&usize_ty));
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(_), "clear") => {
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "push") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "try_push") => {
                if let Some(v) = args.first() {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::CapacityError)))
            }
            (Ty::Columns(elem), "get") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "set") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                if let Some(v) = args.get(1) {
                    let vt = self.check_expr(&v.value, Some(elem));
                    let _ = self.tctx.unify(&vt, elem);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                self.record_builtin_storage(base, resolved, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "pop") => {
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "remove" | "swap_remove") => {
                if let Some(idx_arg) = args.first() {
                    let it = self.check_expr(&idx_arg.value, Some(&usize_ty));
                    let _ = self.tctx.unify(&it, &usize_ty);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Option(elem.clone()))
            }
            (Ty::Columns(elem), "retain_mut") => {
                if let Some(cb) = args.first() {
                    let exp_cb = Ty::Fn {
                        params: vec![(ParamMode::Mut, (**elem).clone())],
                        ret: Box::new(Ty::Bool),
                        needs: Vec::new(),
                    };
                    let ct = self.check_expr(&cb.value, Some(&exp_cb));
                    let _ = self.tctx.unify(&ct, &exp_cb);
                }
                self.require_mut_columns_receiver(base, method, args, call_span);
                Some(Ty::Unit)
            }
            (Ty::Columns(elem), "project") => {
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    if a.label.is_some() || a.mode != ArgMode::Normal {
                        self.diagnostics.push(
                            Diagnostic::error("column projection takes bare field names")
                                .with_code("E0302")
                                .with_primary(a.span, "expected field name"),
                        );
                        continue;
                    }
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            fields.push(segments[0].clone());
                            continue;
                        }
                    }
                    self.diagnostics.push(
                        Diagnostic::error("column projection takes bare field names")
                            .with_code("E0302")
                            .with_primary(a.span, "expected field name"),
                    );
                }
                self.validate_columns_view_fields(elem, &fields, call_span);
                Some(Ty::ColumnsView {
                    elem: elem.clone(),
                    fields,
                })
            }
            (Ty::Columns(elem), "into_table") => {
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error("into_table expects 0 arguments")
                            .with_code("E0309")
                            .with_primary(call_span, "unexpected argument"),
                    );
                }
                self.mark_moved_if_non_copy(base, resolved);
                if let Some(owner) = self.place_root_local(base) {
                    self.invalidate_place_views(owner, base, None, call_span);
                }
                Some(Ty::Table(elem.clone()))
            }
            _ => None,
        }
    }

    fn require_mut_columns_receiver(
        &mut self,
        base: &HirExpr,
        method: &str,
        args: &[HirCallArg],
        call_span: Span,
    ) {
        if let Some(owner) = self
            .place_root_local(base)
            .filter(|id| self.hir.local(*id).is_some_and(|l| l.is_mut))
        {
            self.check_receiver_mut_exclusivity(base, args, call_span);
            self.invalidate_place_views(owner, base, None, call_span);
        } else {
            self.diagnostics.push(
                Diagnostic::error(format!("{method} requires a mutable columns collection"))
                    .with_code("E0405")
                    .with_primary(base.span, "declare with let mut"),
            );
        }
    }

    fn expr_projected_fields(&self, expr: &HirExpr) -> Option<Vec<String>> {
        match &expr.kind {
            HirExprKind::MethodCall { method, args, .. } if method == "project" => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            out.push(segments[0].clone());
                        }
                    }
                }
                (!out.is_empty()).then_some(out)
            }
            HirExprKind::Field { base, field, .. } => {
                if let Some(Ty::ColumnsView { .. }) = self.expr_types.get(&base.id) {
                    Some(vec![field.clone()])
                } else {
                    None
                }
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                self.borrowed_views.get(lid).and_then(|v| v.col_fields.clone())
            }
            _ => None,
        }
    }

    fn effective_col_fields<'b>(
        &'b self,
        root: LocalId,
        explicit: Option<&'b [String]>,
    ) -> Option<&'b [String]> {
        explicit.or_else(|| self.borrowed_views.get(&root).and_then(|v| v.col_fields.as_deref()))
    }

    fn extract_place_path_and_cols(
        &self,
        expr: &HirExpr,
    ) -> Option<(PlacePath, Option<Vec<String>>)> {
        if let HirExprKind::MethodCall { base, method, args, .. } = &expr.kind {
            if method == "project" {
                let place = self.extract_place_path(base)?;
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    if let HirExprKind::Path { segments, .. } = &a.value.kind {
                        if segments.len() == 1 {
                            fields.push(segments[0].clone());
                        }
                    }
                }
                return Some((place, (!fields.is_empty()).then_some(fields)));
            }
        }
        if let HirExprKind::Field { base, field, .. } = &expr.kind {
            let is_col_view = match self.expr_types.get(&base.id) {
                Some(Ty::ColumnsView { .. }) => true,
                _ => matches!(
                    &base.kind,
                    HirExprKind::Path { res: Resolution::Local(lid), .. }
                        if matches!(self.local_types.get(lid), Some(Ty::ColumnsView { .. }))
                ),
            };
            if is_col_view {
                if let Some(place) = self.extract_place_path(base) {
                    return Some((place, Some(vec![field.clone()])));
                }
            }
        }
        Some((self.extract_place_path(expr)?, None))
    }

    fn views_alias(&self, a: LocalId, b: LocalId) -> bool {
        if a == b {
            return true;
        }
        // Aliases through other bindings still require a root-level check.
        match (self.borrowed_views.get(&a), self.borrowed_views.get(&b)) {
            (Some(x), Some(y)) => x.sources.iter().any(|p| y.sources.iter().any(|q| p.root == q.root)),
            (Some(x), None) => x.sources.iter().any(|p| p.root == b),
            (None, Some(y)) => y.sources.iter().any(|p| p.root == a),
            (None, None) => false,
        }
    }

    fn record_borrowed_view_pattern(
        &mut self,
        pat: &HirPattern,
        sources: &[PlacePath],
        col_fields: Option<&[String]>,
    ) {
        let mut locals = HashSet::new();
        collect_pat_locals(pat, &mut locals);
        for local in locals {
            // Destructuring can also move an owned value. Its storage belongs
            // to the new binding, even when a sibling borrows from the input.
            if !self.local_types.get(&local).is_some_and(|ty| {
                views::contains_return_view_in(self.hir, &self.tctx.zonk(ty, false))
            }) {
                continue;
            }
            self.borrowed_views.insert(local, BorrowedViewInfo {
                fields: Box::default(), sources: sources.to_vec(),
                view_aliases: Vec::new(),
                string_init: None,
                col_fields: col_fields.map(<[String]>::to_vec),
                invalidated_at: None,
            });
        }
    }

    fn add_storage_alias_place(&self, place: PlacePath, out: &mut Vec<PlacePath>) {
        let stores_views = self.local_types.get(&place.root).is_some_and(|ty| {
            let ty = self.tctx.resolve(ty);
            views::type_stores_view_loans(self.hir, &ty)
        });
        if stores_views && !out.contains(&place) {
            out.push(place);
        }
    }

    fn collect_view_alias_places(&self, expr: &HirExpr, out: &mut Vec<PlacePath>) {
        for place in views::storage_place_paths(
            self.hir,
            expr,
            &self.expr_types,
            &self.fn_sigs,
            &self.call_trait_ids,
            &self.borrowed_views,
        ) {
            self.add_storage_alias_place(place, out);
        }
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                match views::callee_resolution(callee) {
                    Some(Resolution::Builtin(
                        BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                    )) => {
                        if let Some(arg) = args.first() {
                            self.collect_view_alias_places(&arg.value, out);
                        }
                    }
                    Some(Resolution::Def(did)) => {
                        if let Some(sig) = self.fn_sigs.get(did) {
                            for (arg_index, param_index) in
                                views::call_arg_param_indices(sig, false, args)
                            {
                                if sig.return_loans.borrows_param(param_index) {
                                    for place in views::storage_place_paths(
                                        self.hir,
                                        &args[arg_index].value,
                                        &self.expr_types,
                                        &self.fn_sigs,
                                        &self.call_trait_ids,
                                        &self.borrowed_views,
                                    ) {
                                        self.add_storage_alias_place(place, out);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            HirExprKind::MethodCall { base, method, args, .. } => {
                let sig = views::resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    &self.expr_types,
                    &self.call_trait_ids,
                )
                .and_then(|mid| self.fn_sigs.get(&mid));
                if let Some(sig) = sig {
                    if !sig.return_loans.is_empty() {
                        if sig.return_loans.borrows_param(0) {
                            for place in views::storage_place_paths(
                                self.hir,
                                base,
                                &self.expr_types,
                                &self.fn_sigs,
                                &self.call_trait_ids,
                                &self.borrowed_views,
                            ) {
                                self.add_storage_alias_place(place, out);
                            }
                        }
                        for (arg_index, param_index) in
                            views::call_arg_param_indices(sig, true, args)
                        {
                            if sig.return_loans.borrows_param(param_index) {
                                for place in views::storage_place_paths(
                                    self.hir,
                                    &args[arg_index].value,
                                    &self.expr_types,
                                    &self.fn_sigs,
                                    &self.call_trait_ids,
                                    &self.borrowed_views,
                                ) {
                                    self.add_storage_alias_place(place, out);
                                }
                            }
                        }
                    }
                }
            }
            HirExprKind::Block(block) => {
                if let Some(tail) = &block.tail {
                    self.collect_view_alias_places(tail, out);
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_view_alias_places(tail, out);
                }
                if let Some(other) = else_branch {
                    self.collect_view_alias_places(other, out);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_view_alias_places(&arm.body, out);
                }
            }
            HirExprKind::Try(base) | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_view_alias_places(base, out);
            }
            _ => {}
        }
        for place in self.view_sources(expr) {
            self.add_storage_alias_place(place, out);
        }
    }

    fn view_alias_places(&self, expr: &HirExpr) -> Vec<PlacePath> {
        let mut places = Vec::new();
        self.collect_view_alias_places(expr, &mut places);
        places
    }

    fn record_pattern_view_aliases(
        &mut self,
        pat: &HirPattern,
        aliases: &[PlacePath],
        require_storage: bool,
    ) {
        let mut locals = HashSet::new();
        collect_pat_locals(pat, &mut locals);
        for local in locals {
            let ty = self
                .local_types
                .get(&local)
                .cloned()
                .unwrap_or(Ty::Error);
            let ty = self.tctx.zonk(&ty, true);
            let accepts_alias = if require_storage {
                views::type_stores_view_loans(self.hir, &ty)
            } else {
                views::type_is_view_alias(&ty)
            };
            if !accepts_alias {
                continue;
            }
            let info = self.borrowed_views.entry(local).or_default();
            for alias in aliases {
                if !info.view_aliases.contains(alias) {
                    info.view_aliases.push(alias.clone());
                }
            }
        }
    }

    fn view_overlaps(&self, expr: &HirExpr, other: &PlacePath) -> bool {
        match &expr.kind {
            HirExprKind::If { then_branch, else_branch, .. } =>
                then_branch.tail.as_ref().is_some_and(|e| self.view_overlaps(e, other))
                    || else_branch.as_ref().is_some_and(|e| self.view_overlaps(e, other)),
            HirExprKind::Block(block) => block.tail.as_ref().is_some_and(|e| self.view_overlaps(e, other)),
            _ => match self.extract_place_path(expr) {
                Some(place) if !self.borrowed_views.contains_key(&place.root) => place.overlaps(other),
                _ => self.view_owners(expr).contains(&other.root),
            }
        }
    }

    fn is_static_view_expr(&self, expr: &HirExpr) -> bool {
        let static_elem = |e: &HirExpr| {
            !self
                .expr_types
                .get(&e.id)
                .is_some_and(|t| views::contains_return_view_in(self.hir, t))
                || self.is_static_view_expr(e)
        };
        match &expr.kind {
            HirExprKind::Literal(Literal::String(_) | Literal::RawString { .. }) => true,
            HirExprKind::Field { .. } | HirExprKind::Index { .. } => {
                if let Some(projected) = self.projected_sources(expr) {
                    return projected.is_empty();
                }
                if let Some(place) = views::place_path_from_expr(expr) {
                    if let Some(info) = self.borrowed_views.get(&place.root) {
                        return info.sources.is_empty();
                    }
                }
                false
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                self.borrowed_views.get(lid).is_some_and(|v| v.sources.is_empty())
            }
            HirExprKind::Call { callee, args, .. } => match &callee.kind {
                HirExprKind::Path { res: Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err), .. } => {
                    args.first().is_some_and(|a| self.is_static_view_expr(&a.value))
                }
                HirExprKind::Path { res: Resolution::Def(did), .. } => self
                    .fn_sigs
                    .get(did)
                    .is_some_and(|sig| sig.return_loans.is_empty() && matches!(sig.ret, Ty::Str)),
                _ => false,
            },
            HirExprKind::MethodCall { base, method, args, .. } => {
                if method == "clone" && args.is_empty() {
                    return self.is_static_view_expr(base);
                }
                if matches!(method.as_str(), "new" | "with_capacity")
                    && matches!(
                        &base.kind,
                        HirExprKind::Path {
                            res: Resolution::Builtin(_) | Resolution::Def(_),
                            ..
                        }
                    )
                {
                    return true;
                }
                // A shared conversion borrows only the receiver's backing
                // bytes. Mutable views (entries, get_mut) borrow the receiver
                // storage itself and are never static.
                if let Some(false) = views::collection_return_loan(
                    self.hir,
                    &self.expr_types,
                    base,
                    method,
                    self.expr_types.get(&expr.id),
                ) {
                    return self.is_static_view_expr(base);
                }
                let Some(mid) = views::resolve_method_def(
                    self.hir,
                    base,
                    method,
                    expr.id,
                    &self.expr_types,
                    &self.call_trait_ids,
                ) else {
                    return false;
                };
                let Some(sig) = self.fn_sigs.get(&mid) else {
                    return false;
                };
                if sig.return_loans.is_empty() && matches!(sig.ret, Ty::Str) {
                    return true;
                }
                sig.return_loans.is_empty()
                    && self.hir.fns.get(&mid).is_some_and(|f| f.builtin_owner.is_some())
                    && (!self
                        .expr_types
                        .get(&base.id)
                        .is_some_and(|t| views::contains_return_view_in(self.hir, t))
                        || self.is_static_view_expr(base))
                    && args.iter().all(|a| static_elem(&a.value))
            }
            HirExprKind::Block(b) => b.tail.as_deref().is_some_and(|t| self.is_static_view_expr(t)),
            HirExprKind::If { then_branch, else_branch, .. } => {
                then_branch.tail.as_deref().is_some_and(|t| self.is_static_view_expr(t))
                    && else_branch.as_deref().is_some_and(|e| self.is_static_view_expr(e))
            }
            HirExprKind::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|a| self.is_static_view_expr(&a.body))
            }
            HirExprKind::Loop(body) => {
                let mut saw = false;
                let mut all = true;
                views::for_each_loop_break_block(body, &mut |value| {
                    saw = true;
                    if !self.is_static_view_expr(value) {
                        all = false;
                    }
                });
                saw && all
            }
            HirExprKind::Break(Some(value)) => self.is_static_view_expr(value),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                es.iter().all(&static_elem)
            }
            HirExprKind::ArrayRepeat { value, .. } => static_elem(value),
            HirExprKind::MapLit(entries) => entries
                .iter()
                .all(|(k, v)| static_elem(k) && static_elem(v)),
            HirExprKind::StructLit { fields, rest, .. } => {
                fields.iter().all(|(_, e, _)| static_elem(e))
                    && rest.as_deref().map_or(true, static_elem)
            }
            HirExprKind::EnumShorthand { args, .. } => args.as_ref().map_or(true, |args| {
                args.iter().all(|a| static_elem(&a.value))
            }),
            HirExprKind::Provide { body, .. } => body
                .tail
                .as_deref()
                .is_some_and(|t| self.is_static_view_expr(t)),
            _ => false,
        }
    }

    fn view_owners(&self, expr: &HirExpr) -> Vec<LocalId> {
        PlacePath::roots(&self.view_sources(expr))
    }

    fn propagate_loop_view(&mut self, id: LocalId, path: &[PlaceProj], value: &HirExpr) -> bool {
        let view = &self.borrowed_views[&id];
        if !view.fields.is_empty() {
            // A source already present in one field may be new to another.
            let count = |info: &BorrowedViewInfo| {
                info.fields.iter().map(|field| field.sources.len()).sum::<usize>()
            };
            let before = count(view);
            self.rebind_view_fields(id, path, value);
            return count(&self.borrowed_views[&id]) != before;
        }
        let next = BorrowedViewInfo {
            sources: self.binding_sources(id, value),
            view_aliases: view.view_aliases.clone(),
            col_fields: view.col_fields.clone(),
            ..BorrowedViewInfo::default()
        };
        let view = self.borrowed_views.get_mut(&id).expect("recorded view");
        self.view_branches.changing(id, view);
        let before = view.sources.len();
        loan_flow::Join::join(view, &next);
        view.sources.len() != before
    }

    fn binding_sources(&self, local: LocalId, expr: &HirExpr) -> Vec<PlacePath> {
        if !self.shared_slices.contains(&local) {
            return self.view_sources(expr);
        }
        let mut sources = Vec::new();
        views::for_each_view_result(expr, &mut |value| {
            if matches!(self.expr_types.get(&value.id), Some(Ty::Never)) {
                return;
            }
            // Anonymous storage has no HIR local. Anchor it to the binding
            // so it cannot be returned as a borrow of a caller's buffer.
            let array_temp = matches!(value.kind, HirExprKind::Array(_) | HirExprKind::ArrayRepeat { .. });
            let origins = self.view_sources(value);
            if array_temp || (origins.is_empty() && !self.is_static_view_expr(value)) {
                let anchor = PlacePath::local(local);
                if !sources.contains(&anchor) {
                    sources.push(anchor);
                }
            } else {
                for origin in origins {
                    if !sources.contains(&origin) {
                        sources.push(origin);
                    }
                }
            }
        });
        sources
    }

    fn view_sources(&self, expr: &HirExpr) -> Vec<PlacePath> {
        let mut sources = Vec::new();
        self.collect_view_sources(expr, &mut sources);
        sources
    }

    fn collect_view_sources(&self, expr: &HirExpr, sources: &mut Vec<PlacePath>) {
        let mut add = |path: PlacePath| {
            if !sources.contains(&path) {
                sources.push(path);
            }
        };
        match &expr.kind {
            HirExprKind::Path { segments, res: Resolution::Local(lid) } if segments.len() == 1 => {
                if let Some(view) = self.borrowed_views.get(lid) {
                    view.sources.iter().cloned().for_each(add);
                } else {
                    add(PlacePath::local(*lid));
                }
            }
            HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
                if let Some(projected) = self.projected_sources(expr) {
                    projected.into_iter().for_each(add);
                    return;
                }
                // Only project fields of a direct owner. A field reached through
                // an alias, a call or an index may use different coordinates.
                if let Some(path) = self.extract_place_path(expr) {
                    if !self.borrowed_views.contains_key(&path.root)
                        && path.projs.iter().all(|p| matches!(p, PlaceProj::Field(_)))
                    {
                        add(path);
                        return;
                    }
                }
                self.collect_view_sources(base, sources);
            }
            HirExprKind::Try(base) => self.collect_view_sources(base, sources),
            HirExprKind::Call { callee, args, .. } => match views::callee_resolution(callee) {
                Some(Resolution::Builtin(
                    BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err,
                )) => {
                    if let Some(arg) = args.first() {
                        self.collect_view_sources(&arg.value, sources);
                    }
                }
                Some(Resolution::Def(did)) => {
                    if let Some(sig) = self.fn_sigs.get(did) {
                        for (arg_index, param_index) in
                            views::call_arg_param_indices(sig, false, args)
                        {
                            if sig.return_loans.borrows_param(param_index) {
                                self.collect_view_sources(&args[arg_index].value, sources);
                            }
                        }
                    }
                }
                _ => {}
            },
            HirExprKind::MethodCall { base, method, args, .. } => {
                let mut added_alias_places = false;
                if self
                    .expr_types
                    .get(&expr.id)
                    .is_some_and(views::type_is_view_alias)
                {
                    let places = views::storage_place_paths(
                        self.hir,
                        expr,
                        &self.expr_types,
                        &self.fn_sigs,
                        &self.call_trait_ids,
                        &self.borrowed_views,
                    );
                    if !places.is_empty() {
                        for place in places {
                            add(place);
                        }
                        added_alias_places = true;
                    }
                }
                if !added_alias_places
                    && matches!(
                        views::collection_return_loan(
                            self.hir,
                            &self.expr_types,
                            base,
                            method,
                            self.expr_types.get(&expr.id),
                        ),
                        Some(true)
                    )
                {
                    if let Some(place) = views::place_path_from_expr(base) {
                        add(place);
                    }
                }
                let sig = views::resolve_method_def(self.hir, base, method, expr.id, &self.expr_types, &self.call_trait_ids)
                    .and_then(|mid| self.fn_sigs.get(&mid));
                if let Some(sig) = sig {
                    if sig.return_loans.borrows_param(0) {
                        self.collect_view_sources(base, sources);
                    }
                    for (arg_index, param_index) in
                        views::call_arg_param_indices(sig, true, args)
                    {
                        if sig.return_loans.borrows_param(param_index) {
                            self.collect_view_sources(&args[arg_index].value, sources);
                        }
                    }
                } else {
                    self.collect_view_sources(base, sources);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_view_sources(&arm.body, sources);
                }
            }
            HirExprKind::Block(block) => {
                if let Some(tail) = &block.tail {
                    self.collect_view_sources(tail, sources);
                }
            }
            HirExprKind::Loop(body) => {
                let mut values = Vec::new();
                views::for_each_loop_break_block(body, &mut |value| values.push(value));
                for value in values {
                    self.collect_view_sources(value, sources);
                }
            }
            HirExprKind::Break(Some(value)) => self.collect_view_sources(value, sources),
            HirExprKind::Tuple(elems) | HirExprKind::Array(elems) => {
                for e in elems {
                    self.collect_view_sources(e, sources);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => self.collect_view_sources(value, sources),
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.collect_view_sources(k, sources);
                    self.collect_view_sources(v, sources);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_view_sources(e, sources);
                }
                if let Some(r) = rest {
                    self.collect_view_sources(r, sources);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for arg in args {
                    self.collect_view_sources(&arg.value, sources);
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_view_sources(tail, sources);
                }
                if let Some(other) = else_branch {
                    self.collect_view_sources(other, sources);
                }
            }
            HirExprKind::Provide { body, .. } => {
                if let Some(tail) = &body.tail {
                    self.collect_view_sources(tail, sources);
                }
            }
            _ => {}
        }
    }

    fn check_escaping_return(&mut self, expr: &HirExpr, ret_ty: &Ty) {
        let resolved = self.tctx.resolve(ret_ty);
        if self.temp_row_view_ids.contains(&expr.id) {
            self.diagnostics.push(
                Diagnostic::error("borrowed view of non-Copy Vec element cannot escape this function")
                    .with_code("E0409")
                    .with_primary(expr.span, "view derived from temporary row borrow"),
            );
            return;
        }
        let fn_ret_ty = self
            .cur_ret_ty
            .clone()
            .map(|t| self.tctx.zonk(&t, true))
            .unwrap_or_else(|| self.tctx.zonk(ret_ty, true));
        if (views::uses_t05_view_rules_in(self.hir, &fn_ret_ty)
            || matches!(fn_ret_ty, Ty::Str | Ty::Slice(_)))
            && !matches!(fn_ret_ty, Ty::ColumnsView { .. })
        {
            if let Some(fid) = self.current_fn_id {
                if let (Some(f), Some(sig)) = (self.hir.fns.get(&fid), self.fn_sigs.get(&fid)) {
                    let mut view_diags = Vec::new();
                    views::check_return_view_expr(
                        self.hir,
                        &f.name,
                        &f.params,
                        sig.return_loans,
                        f.return_from.is_some(),
                        expr,
                        &fn_ret_ty,
                        &self.expr_types,
                        &self.local_types,
                        &self.fn_sigs,
                        &self.call_trait_ids,
                        &self.borrowed_views,
                        &mut view_diags,
                    );
                    for d in view_diags {
                        self.diagnostics.push(d);
                    }
                    return;
                }
            }
        }
        if matches!(resolved, Ty::Slice(_)) {
            if matches!(self.expr_types.get(&expr.id), Some(Ty::Array(..) | Ty::VecList(_))) {
                self.diagnostics.push(Diagnostic::error("a view of temporary array or vector storage cannot escape this function")
                    .with_code("E0409").with_primary(expr.span, "borrowed storage expires on return"));
                return;
            }
            match &expr.kind {
                HirExprKind::If { then_branch, else_branch, .. } => {
                    if let Some(tail) = &then_branch.tail { self.check_escaping_return(tail, &resolved); }
                    if let Some(other) = else_branch { self.check_escaping_return(other, &resolved); }
                    return;
                }
                HirExprKind::Block(block) => {
                    if let Some(tail) = &block.tail { self.check_escaping_return(tail, &resolved); }
                    return;
                }
                _ => {}
            }
            for owner in self.view_owners(expr) {
                if !self.current_fn_params.contains(&owner) {
                    let owner_name = self.hir.local(owner).map(|l| l.name.as_str()).unwrap_or("?");
                    let owner_span = self.hir.local(owner).map(|l| l.span);
                    let mut diag = Diagnostic::error(format!(
                        "borrowed view derived from local `{owner_name}` cannot escape this function"
                    ))
                    .with_code("E0409")
                    .with_primary(expr.span, "borrowed view escapes local owner");
                    if let Some(os) = owner_span {
                        diag = diag.with_secondary(os, format!("local `{owner_name}` is destroyed on return"));
                    }
                    diag = diag.with_help(
                        "return an owned value or write results into a caller-provided `mut` buffer",
                    );
                    self.diagnostics.push(diag);
                }
            }
        } else if contains_view(self.hir, &self.tctx.zonk(ret_ty, true)) {
            self.diagnostics.push(Diagnostic::error("a nested borrowed view cannot escape this function")
                .with_code("E0409").with_primary(expr.span, "returning a value containing borrowed storage")
                .with_help("return owned elements or write to a caller-provided buffer"));
        } else if ty_may_contain_fn(&self.tctx.zonk(ret_ty, false)) {
            let mut caps = Vec::new();
            self.collect_escaping_closure_caps(expr, &mut caps);
            if matches!(self.tctx.zonk(ret_ty, false), Ty::Closure { .. }) {
                caps.retain(|(lid, _)| {
                    self.local_types.get(lid).is_some_and(|t| {
                        let z = self.tctx.zonk(t, true);
                        views::contains_return_view_in(self.hir, &z)
                    })
                });
            }
            if let Some(&(cap_lid, cap_span)) = caps.first() {
                let cap_name = self.hir.local(cap_lid).map(|l| l.name.as_str()).unwrap_or("?");
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "closure capturing local `{cap_name}` cannot escape this function"
                    ))
                    .with_code("E0409")
                    .with_primary(expr.span, "escaping closure")
                    .with_secondary(cap_span, format!("captures local `{cap_name}` here"))
                    .with_help("return an owned struct holding the required state instead of a capturing closure"),
                );
            }
        }
    }

    fn record_escaping_closure_let(&mut self, pattern: &HirPattern, init: &HirExpr) {
        if let (HirPatternKind::Tuple(ps), HirExprKind::Tuple(es)) = (&pattern.kind, &init.kind) {
            if ps.len() == es.len() {
                for (p, e) in ps.iter().zip(es.iter()) {
                    self.record_escaping_closure_let(p, e);
                }
                return;
            }
        }
        let mut caps = Vec::new();
        self.collect_escaping_closure_caps(init, &mut caps);
        if caps.is_empty() {
            return;
        }
        let mut bound = HashSet::new();
        collect_pat_locals(pattern, &mut bound);
        for lid in bound {
            let may_hold_fn = self
                .local_types
                .get(&lid)
                .map_or(true, |t| ty_may_contain_fn(&self.tctx.zonk(t, false)));
            if may_hold_fn {
                self.escaping_closure_locals.insert(lid, caps.clone());
            }
        }
    }

    fn record_closure_captures_let(&mut self, pattern: &HirPattern, init: &HirExpr) {
        let HirPatternKind::Binding { local, .. } = &pattern.kind else {
            return;
        };
        let entry = match &init.kind {
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut mut_caps);
                let mut extra_caps = Vec::new();
                let mut extra_mut = Vec::new();
                for &(cid, _) in &caps {
                    if let Some((cc, cm)) = self.closure_captures.get(&cid) {
                        extra_caps.extend(cc.iter().copied());
                        extra_mut.extend(cm.iter().copied());
                    }
                }
                caps.extend(extra_caps);
                mut_caps.extend(extra_mut);
                (!caps.is_empty() || !mut_caps.is_empty()).then_some((caps, mut_caps))
            }
            HirExprKind::Path {
                segments,
                res: Resolution::Local(src),
            } if segments.len() == 1 => self.closure_captures.get(src).cloned(),
            _ => None,
        };
        if let Some(pair) = entry {
            self.closure_captures.insert(*local, pair);
        }
    }

    fn check_closure_var_exclusivity(&mut self, body: &HirBlock) {
        let mut live = HashSet::new();
        self.walk_closure_block(body, &mut live, true);
    }

    fn closure_capture_aliases_access(
        &self,
        accessed: LocalId,
        captured: LocalId,
        access_is_mut: bool,
    ) -> bool {
        if accessed == captured {
            return true;
        }
        let holder = self
            .local_types
            .get(&captured)
            .map(|ty| self.tctx.resolve(ty))
            .is_some_and(|ty| match ty {
                Ty::View(inner) | Ty::MutView(inner) => matches!(
                    self.tctx.resolve(&inner),
                    Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::Table(_) | Ty::Columns(_)
                ),
                Ty::VecList(_) | Ty::Map(..) | Ty::Set(_) | Ty::Table(_) | Ty::Columns(_) => true,
                _ => false,
            });
        if holder && !access_is_mut {
            // Reading a source while a closure mutates a container that holds
            // view descriptors does not touch the source bytes.
            return false;
        }
        self.views_alias(accessed, captured)
    }

    fn check_local_against_live_closures(
        &mut self,
        lid: LocalId,
        span: Span,
        is_mut: bool,
        live_after: &HashSet<LocalId>,
    ) {
        let mut live_sorted: Vec<LocalId> = live_after.iter().copied().collect();
        live_sorted.sort_by_key(|l| l.0);
        for clid in live_sorted {
            if clid == lid {
                continue;
            }
            let Some((caps, mut_caps)) = self.closure_captures.get(&clid) else {
                continue;
            };
            if let Some(&(_, cap_span)) = mut_caps
                .iter()
                .find(|(c, _)| self.closure_capture_aliases_access(lid, *c, is_mut))
            {
                let cname = self.hir.local(clid).map(|l| l.name.as_str()).unwrap_or("closure");
                let vname = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                self.diagnostics.push(
                    Diagnostic::error(format!(
                        "Law of Exclusivity violation: cannot access `{vname}` while closure `{cname}` holds an active mutable capture of `{vname}`"
                    ))
                    .with_code("E0404")
                    .with_primary(span, format!("conflicting access to `{vname}` while `{cname}` is still live"))
                    .with_secondary(cap_span, format!("`{vname}` mutably captured by `{cname}` here"))
                    .with_help(format!("finish calling `{cname}` before reading or modifying `{vname}`")),
                );
                return;
            }
            if is_mut {
                if let Some(&(cap_id, cap_span)) = caps.iter().find(|(c, _)| self.views_alias(lid, *c)) {
                    let is_copy_cap = self
                        .local_types
                        .get(&cap_id)
                        .is_some_and(|t| self.tctx.zonk(t, true).is_copy(self.hir));
                    if !is_copy_cap {
                        let cname = self.hir.local(clid).map(|l| l.name.as_str()).unwrap_or("closure");
                        let vname = self.hir.local(lid).map(|l| l.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "Law of Exclusivity violation: cannot mutate `{vname}` while closure `{cname}` holds an active borrow of `{vname}`"
                            ))
                            .with_code("E0404")
                            .with_primary(span, format!("conflicting mutation of `{vname}` while `{cname}` is still live"))
                            .with_secondary(cap_span, format!("`{vname}` borrowed by `{cname}` here"))
                            .with_help(format!("finish calling `{cname}` before modifying `{vname}`")),
                        );
                        return;
                    }
                }
            }
        }
    }

    fn walk_closure_block(
        &mut self,
        block: &HirBlock,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        if let Some(tail) = &block.tail {
            self.walk_closure_expr(tail, live, emit);
        }
        for stmt in block.stmts.iter().rev() {
            self.walk_closure_stmt(stmt, live, emit);
        }
    }

    fn walk_closure_stmt(
        &mut self,
        stmt: &HirStmt,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                    live.remove(local);
                }
                if let Some(eb) = else_branch {
                    let mut elive = live.clone();
                    self.walk_closure_block(eb, &mut elive, emit);
                    live.extend(elive);
                }
                if !matches!(init.kind, HirExprKind::Closure { .. }) {
                    self.walk_closure_expr(init, live, emit);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some(root) = self.place_root_local(target) {
                    if emit {
                        self.check_local_against_live_closures(root, target.span, true, live);
                    }
                }
                if let HirExprKind::Index { index, .. } = &target.kind {
                    self.walk_closure_expr(index, live, emit);
                }
                self.walk_closure_expr(value, live, emit);
            }
            HirStmtKind::Expr { expr, .. } => self.walk_closure_expr(expr, live, emit),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }

    fn walk_closure_expr(
        &mut self,
        expr: &HirExpr,
        live: &mut HashSet<LocalId>,
        emit: bool,
    ) {
        match &expr.kind {
            HirExprKind::Path {
                segments,
                res: Resolution::Local(lid),
            } if segments.len() == 1 => {
                if emit {
                    let is_mut = self.mut_access_exprs.contains(&expr.id)
                        || self.move_access_exprs.contains(&expr.id);
                    self.check_local_against_live_closures(*lid, expr.span, is_mut, live);
                }
                if self.closure_captures.contains_key(lid) {
                    live.insert(*lid);
                }
            }
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut mut_caps);
                if emit {
                    for (cid, cspan) in caps {
                        let is_mut = mut_caps.iter().any(|(m, _)| *m == cid);
                        self.check_local_against_live_closures(cid, cspan, is_mut, live);
                    }
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                if let HirExprKind::Path {
                    segments,
                    res: Resolution::Local(clid),
                } = &callee.kind
                {
                    if segments.len() == 1 && self.closure_captures.contains_key(clid) {
                        live.insert(*clid);
                    }
                }
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
                self.walk_closure_expr(callee, live, emit);
            }
            HirExprKind::MethodCall { base, args, .. } => {
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
                if emit
                    && (self.mut_access_exprs.contains(&base.id)
                        || self.move_access_exprs.contains(&base.id))
                {
                    if let Some(root) = self.place_root_local(base) {
                        self.check_local_against_live_closures(root, base.span, true, live);
                    }
                }
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Field { base, .. }
            | HirExprKind::Unary { expr: base, .. }
            | HirExprKind::Try(base)
            | HirExprKind::TypeApply { expr: base, .. } => {
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Index { base, index } => {
                self.walk_closure_expr(index, live, emit);
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::Binary { lhs, rhs, .. } => {
                self.walk_closure_expr(rhs, live, emit);
                self.walk_closure_expr(lhs, live, emit);
            }
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let mut tlive = live.clone();
                self.walk_closure_block(then_branch, &mut tlive, emit);
                let mut elive = live.clone();
                if let Some(eb) = else_branch {
                    self.walk_closure_expr(eb, &mut elive, emit);
                }
                live.clear();
                live.extend(tlive);
                live.extend(elive);
                self.walk_closure_expr(cond, live, emit);
            }
            HirExprKind::Match { scrutinee, arms } => {
                let mut joined = HashSet::new();
                for arm in arms {
                    let mut alive = live.clone();
                    self.walk_closure_expr(&arm.body, &mut alive, emit);
                    if let Some(g) = &arm.guard {
                        self.walk_closure_expr(g, &mut alive, emit);
                    }
                    joined.extend(alive);
                }
                *live = joined;
                self.walk_closure_expr(scrutinee, live, emit);
            }
            HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => {
                self.walk_closure_block(b, live, emit);
            }
            HirExprKind::While { cond, body } => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut iter = cur.clone();
                    self.walk_closure_block(body, &mut iter, false);
                    self.walk_closure_expr(cond, &mut iter, false);
                    iter.extend(after.iter().copied());
                    cur = iter;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                    self.walk_closure_expr(cond, &mut body_live, true);
                }
                *live = cur;
            }
            HirExprKind::Loop(body) => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut iter = cur.clone();
                    self.walk_closure_block(body, &mut iter, false);
                    iter.extend(after.iter().copied());
                    cur = iter;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                }
                *live = cur;
            }
            HirExprKind::For { iter, body, .. } => {
                let after = live.clone();
                let mut cur = after.clone();
                for _ in 0..3 {
                    let prev = cur.clone();
                    let mut il = cur.clone();
                    self.walk_closure_block(body, &mut il, false);
                    il.extend(after.iter().copied());
                    cur = il;
                    if cur == prev {
                        break;
                    }
                }
                if emit {
                    let mut body_live = cur.clone();
                    self.walk_closure_block(body, &mut body_live, true);
                }
                *live = cur;
                self.walk_closure_expr(iter, live, emit);
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es.iter().rev() {
                    self.walk_closure_expr(e, live, emit);
                }
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries.iter().rev() {
                    self.walk_closure_expr(v, live, emit);
                    self.walk_closure_expr(k, live, emit);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.walk_closure_expr(count, live, emit);
                self.walk_closure_expr(value, live, emit);
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                if let Some(r) = rest {
                    self.walk_closure_expr(r, live, emit);
                }
                for (_, e, _) in fields.iter().rev() {
                    self.walk_closure_expr(e, live, emit);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args.iter().rev() {
                    self.walk_closure_expr(&a.value, live, emit);
                }
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(e) = end {
                    self.walk_closure_expr(e, live, emit);
                }
                if let Some(s) = start {
                    self.walk_closure_expr(s, live, emit);
                }
            }
            HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
                self.walk_closure_expr(e, live, emit);
            }
            HirExprKind::Assert { cond, message } => {
                if let Some(m) = message {
                    self.walk_closure_expr(m, live, emit);
                }
                self.walk_closure_expr(cond, live, emit);
            }
            HirExprKind::FieldProject { base, .. } => {
                self.walk_closure_expr(base, live, emit);
            }
            HirExprKind::FormatString { parts } => {
                for p in parts.iter().rev() {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.walk_closure_expr(inner, live, emit);
                    }
                }
            }
            HirExprKind::ComptimeFor { body, .. } => {
                self.walk_closure_block(body, live, emit);
            }
            HirExprKind::Literal(_)
            | HirExprKind::Path { .. }
            | HirExprKind::EnumShorthand { args: None, .. }
            | HirExprKind::Return(None)
            | HirExprKind::Break(None)
            | HirExprKind::Continue
            | HirExprKind::Error => {}
        }
    }

    fn collect_escaping_closure_caps(&self, expr: &HirExpr, out: &mut Vec<(LocalId, Span)>) {
        match &expr.kind {
            HirExprKind::Closure { params, body, .. } => {
                let mut bound = HashSet::new();
                for (_, pat, _) in params {
                    collect_pat_locals(pat, &mut bound);
                }
                let mut caps = Vec::new();
                collect_expr_free_locals(body, &bound, &mut caps);
                let mut mut_caps = Vec::new();
                collect_expr_mut_free_locals(body, &bound, &mut mut_caps);
                if let Some(&hit) = mut_caps.first().or_else(|| caps.first()) {
                    out.push(hit);
                }
            }
            HirExprKind::Path { res: Resolution::Local(lid), .. } => {
                if let Some(caps) = self.escaping_closure_locals.get(lid) {
                    out.extend(caps.iter().copied());
                }
            }
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.collect_escaping_closure_caps(tail, out);
                }
                if let Some(other) = else_branch {
                    self.collect_escaping_closure_caps(other, out);
                }
            }
            HirExprKind::Block(block) | HirExprKind::Provide { body: block, .. } => {
                if let Some(tail) = &block.tail {
                    self.collect_escaping_closure_caps(tail, out);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.collect_escaping_closure_caps(&arm.body, out);
                }
            }
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.collect_escaping_closure_caps(e, out);
                }
            }
            HirExprKind::ArrayRepeat { value, .. } => {
                self.collect_escaping_closure_caps(value, out);
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.collect_escaping_closure_caps(e, out);
                }
                if let Some(r) = rest {
                    self.collect_escaping_closure_caps(r, out);
                }
            }
            HirExprKind::EnumShorthand { args: Some(args), .. } => {
                for a in args {
                    self.collect_escaping_closure_caps(&a.value, out);
                }
            }
            HirExprKind::Call { callee, args, .. } => {
                let mut inner = callee.as_ref();
                while let HirExprKind::TypeApply { expr, .. } = &inner.kind {
                    inner = expr.as_ref();
                }
                if matches!(
                    &inner.kind,
                    HirExprKind::Path {
                        res: Resolution::Variant(..)
                            | Resolution::Builtin(BuiltinSym::Some | BuiltinSym::Ok | BuiltinSym::Err),
                        ..
                    }
                ) {
                    for a in args {
                        self.collect_escaping_closure_caps(&a.value, out);
                    }
                }
            }
            HirExprKind::Field { base, .. }
            | HirExprKind::Index { base, .. }
            | HirExprKind::TypeApply { expr: base, .. } => {
                self.collect_escaping_closure_caps(base, out);
            }
            _ => {}
        }
    }

    fn check_mut_iter_structural_op(&mut self, base: &HirExpr, method: &str, method_span: Span) {
        let is_structural = matches!(
            method,
            "remove"
                | "swap_remove"
                | "insert"
                | "try_insert"
                | "clear"
                | "reserve"
                | "retain_mut"
                | "retain_id_mut"
                | "push"
                | "push_str"
                | "push_scalar"
                | "pop"
                | "next"
        );
        if !is_structural {
            return;
        }
        let Some(place) = self.extract_place_path(base) else {
            return;
        };
        if let Some(iter) = self
            .active_mut_iters
            .iter()
            .find(|it| it.place.overlaps(&place))
        {
            let name = place.display(self.hir);
            self.diagnostics.push(
                Diagnostic::error(format!(
                    "Cannot call `{method}` on `{name}` during mutable iteration."
                ))
                .with_code("E0403")
                .with_primary(
                    method_span,
                    format!("table is exclusively borrowed by loop iterator `{}`", iter.binder),
                )
                .with_secondary(iter.for_span, "mutable iteration started here")
                .with_help(format!(
                    "use `{name}.retain_mut(|mut {}| ...)` to filter in place, or collect IDs into a buffer and remove them after the loop.",
                    iter.binder
                )),
            );
        }
    }

    // Moving an owner requires exclusive access even if its containing local
    // stays initialized. Follow only result paths, never conditions or reads.
    fn record_move(&mut self, expr: &HirExpr, ty: &Ty) {
        match &expr.kind {
            HirExprKind::If { then_branch, else_branch, .. } => {
                if let Some(tail) = &then_branch.tail {
                    self.record_move(tail, ty);
                }
                if let Some(other) = else_branch {
                    self.record_move(other, ty);
                }
            }
            HirExprKind::Block(block) | HirExprKind::Provide { body: block, .. } => {
                if let Some(tail) = &block.tail {
                    self.record_move(tail, ty);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.record_move(&arm.body, ty);
                }
            }
            _ => {
                if let Some(place) = self.extract_place_path(expr) {
                    let ty = self.tctx.zonk(ty, true);
                    if !matches!(ty, Ty::Str | Ty::Slice(_) | Ty::View(_) | Ty::Fn { .. })
                        && !self.copy_proven(&ty)
                    {
                        self.move_access_exprs.insert(expr.id);
                        self.check_task_write(&place, expr.span);
                    }
                }
            }
        }
    }

    fn mark_moved_if_non_copy(&mut self, expr: &HirExpr, ty: &Ty) {
        if let HirExprKind::Path {
            segments,
            res: Resolution::Local(lid),
        } = &expr.kind
        {
            if segments.len() == 1 && !self.copy_proven(&self.tctx.zonk(ty, true)) {
                self.move_access_exprs.insert(expr.id);
                self.invalidate_borrowed_views(*lid, expr.span);
                self.moved_locals.insert(*lid, expr.span);
            }
        } else {
            self.record_move(expr, ty);
        }
    }

    fn extract_place_path(&self, expr: &HirExpr) -> Option<PlacePath> {
        let mut projs = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    segments,
                    res: Resolution::Local(lid),
                } if segments.len() == 1 => {
                    projs.reverse();
                    return Some(PlacePath { root: *lid, projs });
                }
                HirExprKind::Field { base, field, .. } => {
                    projs.push(PlaceProj::Field(field.clone()));
                    cur = base;
                }
                HirExprKind::Index { base, index } => {
                    projs.push(PlaceProj::from_index(index));
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    fn is_shared_binding(&self, id: LocalId) -> bool {
        self.local_types.get(&id) == Some(&Ty::Str) || self.shared_slices.contains(&id)
    }

    fn is_shared_view(&self, expr: &HirExpr) -> bool {
        match &expr.kind {
            HirExprKind::Index { base, index } => {
                matches!(index.kind, HirExprKind::Range { .. }) || self.is_shared_view(base)
            }
            HirExprKind::Field { base, .. } => {
                // A mutable packet may replace a shared slice header. Only a
                // separate exclusive loan can authorize writes to its elements.
                let field_ty = self.expr_types.get(&expr.id).cloned().or_else(|| {
                    let (root, fields) = view_fields::field_path(expr)?;
                    fields.iter().try_fold(self.local_types.get(&root)?.clone(), |ty, field| {
                        match field {
                            PlaceProj::Field(name) => self.resolve_struct_field_ty(&ty, name),
                            PlaceProj::Index(_) => match ty { Ty::Array(elem, _) | Ty::Slice(elem) => Some(*elem), _ => None },
                            _ => None,
                        }
                    })
                });
                matches!(field_ty, Some(Ty::Slice(_) | Ty::View(_))) || self.is_shared_view(base)
            }
            HirExprKind::Path { res: Resolution::Local(id), .. } => self.shared_slices.contains(id),
            _ => false,
        }
    }

    fn place_root_local(&self, expr: &HirExpr) -> Option<LocalId> {
        let mut cur = expr;
        loop {
            match &cur.kind {
                HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } => return Some(*lid),
                HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => cur = base,
                _ => return None,
            }
        }
    }

    fn is_bare_local(&self, expr: &HirExpr) -> bool {
        matches!(
            &expr.kind,
            HirExprKind::Path {
                segments,
                res: Resolution::Local(_),
            } if segments.len() == 1
        )
    }

    fn check_entry_point_cap_reachability(&mut self) {
        if self.fn_direct_unavailable_caps.is_empty() {
            return;
        }
        let mut main_roots: Vec<(String, DefId, Vec<DefId>)> = self
            .hir
            .fns
            .iter()
            .filter(|(_, f)| f.name == "main")
            .map(|(&id, f)| {
                let callees = self.fn_direct_callees.get(&id).cloned().unwrap_or_default();
                (f.name.clone(), id, callees)
            })
            .collect();
        main_roots.sort_by_key(|(_, id, _)| id.0);
        let test_roots = std::mem::take(&mut self.test_roots);
        let fn_direct_unavailable = std::mem::take(&mut self.fn_direct_unavailable_caps);
        let fn_direct_callees = std::mem::take(&mut self.fn_direct_callees);

        let mut report = |root_label: &str, root_fn: Option<DefId>, start_callees: &[DefId]| {
            let mut visited = HashSet::new();
            let mut reported = HashSet::new();
            if let Some(id) = root_fn {
                visited.insert(id);
            }
            let mut stack: Vec<DefId> = start_callees.to_vec();
            while let Some(fid) = stack.pop() {
                if !visited.insert(fid) {
                    continue;
                }
                if let Some(caps) = fn_direct_unavailable.get(&fid) {
                    let callee_name = self.hir.fns.get(&fid).map_or("?", |f| f.name.as_str());
                    for (cap, cap_span) in caps {
                        if reported.insert(cap.clone()) {
                            self.emit_unavailable_cap_provider(
                                cap,
                                *cap_span,
                                Some(format!(
                                    "no runtime provider for capability `{cap}` is available on this target yet (`{root_label}` reaches `{callee_name}`)"
                                )),
                            );
                        }
                    }
                }
                if let Some(next) = fn_direct_callees.get(&fid) {
                    stack.extend(next.iter().copied());
                }
            }
        };

        for (name, id, callees) in &main_roots {
            report(name, Some(*id), callees);
        }
        for (name, callees) in &test_roots {
            let label = format!("test \"{name}\"");
            report(&label, None, callees);
        }
    }

    fn check_gpu_print_reachability(&mut self) {
        let gpu_roots: Vec<DefId> = self
            .hir
            .fns
            .iter()
            .filter(|(_, f)| f.attrs.gpu_stage.is_some())
            .map(|(&id, _)| id)
            .collect();
        if gpu_roots.is_empty() {
            return;
        }
        fn scan_block(
            checker: &Checker<'_>,
            block: &HirBlock,
            print_span: &mut Option<Span>,
            callees: &mut Vec<DefId>,
        ) {
            for s in &block.stmts {
                match &s.kind {
                    HirStmtKind::Let { init, else_branch, .. } => {
                        scan_expr(checker, init, print_span, callees);
                        if let Some(eb) = else_branch {
                            scan_block(checker, eb, print_span, callees);
                        }
                    }
                    HirStmtKind::Expr { expr, .. } => {
                        scan_expr(checker, expr, print_span, callees);
                    }
                    HirStmtKind::Assign { target, value, .. } => {
                        scan_expr(checker, target, print_span, callees);
                        scan_expr(checker, value, print_span, callees);
                    }
                    HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
                }
            }
            if let Some(t) = &block.tail {
                scan_expr(checker, t, print_span, callees);
            }
        }
        fn scan_expr(
            checker: &Checker<'_>,
            expr: &HirExpr,
            print_span: &mut Option<Span>,
            callees: &mut Vec<DefId>,
        ) {
            match &expr.kind {
                HirExprKind::Call { callee, args, .. } => {
                    match &callee.kind {
                        HirExprKind::Path {
                            res: Resolution::Builtin(BuiltinSym::FnPrint | BuiltinSym::FnPrintln),
                            ..
                        } if print_span.is_none() => {
                            *print_span = Some(expr.span);
                        }
                        HirExprKind::Path {
                            res: Resolution::Def(did),
                            ..
                        } => callees.push(*did),
                        _ => scan_expr(checker, callee, print_span, callees),
                    }
                    for a in args {
                        scan_expr(checker, &a.value, print_span, callees);
                    }
                }
                HirExprKind::MethodCall { base, method, args, .. } => {
                    scan_expr(checker, base, print_span, callees);
                    if let Some(base_ty) = checker.expr_types.get(&base.id) {
                        let resolved = checker.tctx.resolve(base_ty);
                        let owner = match resolved {
                            Ty::Named(did, _) => Some(did),
                            Ty::TypeRef(inner) => match checker.tctx.resolve(&inner) {
                                Ty::Named(did, _) => Some(did),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let Some(owner) = owner {
                            if let Some(&tid) = checker.call_trait_ids.get(&expr.id) {
                                if let Some(cands) =
                                    checker.hir.all_trait_impl_methods.get(&(owner, method.clone()))
                                {
                                    for c in cands {
                                        if c.trait_id == tid {
                                            callees.push(c.fn_id);
                                        }
                                    }
                                }
                            } else if let Some(&mid) =
                                checker.hir.inherent_methods.get(&(owner, method.clone()))
                            {
                                callees.push(mid);
                            } else if let Some(cands) =
                                checker.hir.all_trait_impl_methods.get(&(owner, method.clone()))
                            {
                                for c in cands {
                                    callees.push(c.fn_id);
                                }
                            } else if let Some(&(_, mid)) =
                                checker.hir.trait_impl_methods.get(&(owner, method.clone()))
                            {
                                callees.push(mid);
                            }
                        }
                    }
                    for a in args {
                        scan_expr(checker, &a.value, print_span, callees);
                    }
                }
                HirExprKind::Block(b) | HirExprKind::Loop(b) => {
                    scan_block(checker, b, print_span, callees);
                }
                HirExprKind::If { cond, then_branch, else_branch, .. } => {
                    scan_expr(checker, cond, print_span, callees);
                    scan_block(checker, then_branch, print_span, callees);
                    if let Some(e) = else_branch {
                        scan_expr(checker, e, print_span, callees);
                    }
                }
                HirExprKind::While { cond, body, .. } => {
                    scan_expr(checker, cond, print_span, callees);
                    scan_block(checker, body, print_span, callees);
                }
                HirExprKind::For { iter, body, .. } => {
                    scan_expr(checker, iter, print_span, callees);
                    scan_block(checker, body, print_span, callees);
                }
                HirExprKind::Match { scrutinee, arms } => {
                    scan_expr(checker, scrutinee, print_span, callees);
                    for a in arms {
                        if let Some(g) = &a.guard {
                            scan_expr(checker, g, print_span, callees);
                        }
                        scan_expr(checker, &a.body, print_span, callees);
                    }
                }
                HirExprKind::Binary { lhs, rhs, .. } => {
                    scan_expr(checker, lhs, print_span, callees);
                    scan_expr(checker, rhs, print_span, callees);
                }
                HirExprKind::Unary { expr: e, .. }
                | HirExprKind::Try(e)
                | HirExprKind::Field { base: e, .. }
                | HirExprKind::TypeApply { expr: e, .. }
                | HirExprKind::Closure { body: e, .. } => {
                    scan_expr(checker, e, print_span, callees);
                }
                HirExprKind::Index { base, index } => {
                    scan_expr(checker, base, print_span, callees);
                    scan_expr(checker, index, print_span, callees);
                }
                HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                    for e in es {
                        scan_expr(checker, e, print_span, callees);
                    }
                }
                HirExprKind::StructLit { fields, rest, .. } => {
                    for (_, e, _) in fields {
                        scan_expr(checker, e, print_span, callees);
                    }
                    if let Some(r) = rest {
                        scan_expr(checker, r, print_span, callees);
                    }
                }
                HirExprKind::ArrayRepeat { value, count, .. } => {
                    scan_expr(checker, value, print_span, callees);
                    scan_expr(checker, count, print_span, callees);
                }
                HirExprKind::MapLit(entries) => {
                    for (k, v) in entries {
                        scan_expr(checker, k, print_span, callees);
                        scan_expr(checker, v, print_span, callees);
                    }
                }
                HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
                    scan_expr(checker, e, print_span, callees);
                }
                _ => {}
            }
        }
        for root in gpu_roots {
            let mut visited = HashSet::new();
            let mut stack = vec![root];
            visited.insert(root);
            while let Some(fid) = stack.pop() {
                let Some(f) = self.hir.fns.get(&fid) else { continue };
                let Some(body) = &f.body else { continue };
                let mut print_span = None;
                let mut callees = Vec::new();
                scan_block(self, body, &mut print_span, &mut callees);
                if fid != root {
                    if let Some(sp) = print_span {
                        let root_name = self.hir.fns.get(&root).map_or("?", |rf| rf.name.as_str());
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "@gpu function `{root_name}` transitively reaches host I/O (`print`/`println`) in `{}`",
                                f.name
                            ))
                            .with_code("E_GPU_EFFECT")
                            .with_primary(sp, "forbidden host I/O reachable from `@gpu`"),
                        );
                    }
                }
                for cid in callees {
                    if visited.insert(cid) {
                        stack.push(cid);
                    }
                }
            }
        }
    }

    fn check_default_cycles(&mut self) {
        if !self
            .hir
            .fns
            .values()
            .any(|f| f.params.iter().any(|p| p.default.is_some()))
        {
            return;
        }
        let mut fn_ids: Vec<DefId> = self.hir.fns.keys().copied().collect();
        fn_ids.sort_by_key(|id| id.0);
        let mut edges: DefaultEdges = HashMap::new();
        for did in fn_ids {
            let f = &self.hir.fns[&did];
            for (i, p) in f.params.iter().enumerate() {
                let Some(ref default) = p.default else {
                    continue;
                };
                let mut calls = Vec::new();
                collect_default_omitted_edges(self.hir, &self.local_types, default, &mut calls);
                if !calls.is_empty() {
                    edges.insert((did, i), calls);
                }
            }
        }
        let mut state: HashMap<(DefId, usize), u8> = HashMap::new();
        let mut keys: Vec<(DefId, usize)> = edges.keys().copied().collect();
        keys.sort_by_key(|&(d, i)| (d.0, i));
        for key in keys {
            if state.get(&key).copied().unwrap_or(0) == 0 {
                self.visit_default_cycle(key, &edges, &mut state);
            }
        }
    }

    fn visit_default_cycle(
        &mut self,
        node: (DefId, usize),
        edges: &DefaultEdges,
        state: &mut HashMap<(DefId, usize), u8>,
    ) {
        state.insert(node, 1);
        if let Some(nexts) = edges.get(&node) {
            for &(target_did, target_idx, span) in nexts {
                let next = (target_did, target_idx);
                match state.get(&next).copied().unwrap_or(0) {
                    1 => {
                        let f = &self.hir.fns[&target_did];
                        let pname = f.params.get(target_idx).map(|p| p.name.as_str()).unwrap_or("?");
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cyclic default argument expansion involving `{}` parameter `{pname}`",
                                f.name
                            ))
                            .with_code("E0301")
                            .with_primary(span, "call omits a parameter whose default forms a cycle"),
                        );
                    }
                    0 => self.visit_default_cycle(next, edges, state),
                    _ => {}
                }
            }
        }
        state.insert(node, 2);
    }

    fn type_mismatch(&mut self, span: Span, expected: &Ty, found: &Ty) {
        let e = self.tctx.zonk(expected, true);
        let f = self.tctx.zonk(found, true);
        if matches!(e, Ty::Error) || matches!(f, Ty::Error) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(format!(
                "type mismatch: expected `{}`, found `{}`",
                e.display(self.hir),
                f.display(self.hir)
            ))
            .with_code("E0301")
            .with_primary(span, format!("expected `{}`", e.display(self.hir))),
        );
    }
}

fn pattern_name(pat: &HirPattern) -> Option<&str> {
    match &pat.kind {
        HirPatternKind::Binding { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

fn op_to_bin(op: AssignOp) -> BinaryOp {
    match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::RemAssign => BinaryOp::Rem,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        AssignOp::Assign => BinaryOp::Eq,
    }
}

fn col_name_sets_overlap(a: Option<&[String]>, b: Option<&[String]>) -> bool {
    match (a, b) {
        (Some(xs), Some(ys)) => xs.iter().any(|x| ys.contains(x)),
        _ => true,
    }
}

fn contains_view(hir: &HirModule, ty: &Ty) -> bool {
    let mut visiting = HashSet::new();
    contains_view_inner(hir, ty, &mut visiting)
}

fn contains_view_inner(hir: &HirModule, ty: &Ty, visiting: &mut HashSet<DefId>) -> bool {
    match ty {
        Ty::Slice(_) | Ty::View(_) | Ty::MutView(_) | Ty::ColumnsView { .. } | Ty::MapEntry(..) | Ty::DynTrait(_) => true,
        Ty::Owned(_) | Ty::Shared(_) | Ty::Box(_) | Ty::BoxDyn(_) | Ty::Closure { .. } | Ty::Iter(_) | Ty::Ptr(_) | Ty::MutPtr(_) | Ty::Secret(_) | Ty::Chan(_) | Ty::Lock(_) | Ty::AtomicU64 | Ty::AtomicBool | Ty::StrSpan | Ty::ByteSpan | Ty::StrSpan64 => false,
        Ty::Tuple(fields) => fields.iter().any(|f| contains_view_inner(hir, f, visiting)),
        Ty::Named(id, fields) => {
            if let Some(s) = hir.structs.get(id) {
                if s.is_view {
                    return true;
                }
                if visiting.insert(*id) {
                    let any = s.fields.iter().any(|f| {
                        let fty = resolve_hir_type(hir, &f.ty);
                        contains_view_inner(hir, &fty, visiting)
                    });
                    visiting.remove(id);
                    if any {
                        return true;
                    }
                }
            }
            fields.iter().any(|f| contains_view_inner(hir, f, visiting))
        }
        Ty::Array(t, _) | Ty::Option(t) | Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t) | Ty::Set(t) => {
            contains_view_inner(hir, t, visiting)
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            contains_view_inner(hir, a, visiting) || contains_view_inner(hir, b, visiting)
        }
        _ => false,
    }
}

fn ty_may_contain_fn(ty: &Ty) -> bool {
    match ty {
        Ty::Fn { .. } | Ty::Closure { .. } | Ty::DynTrait(_) | Ty::BoxDyn(_) | Ty::Infer(_) | Ty::TypeParam(..) | Ty::Named(..) => true,
        Ty::Tuple(fields) => fields.iter().any(ty_may_contain_fn),
        Ty::Array(t, _)
        | Ty::Slice(t)
        | Ty::Option(t)
        | Ty::VecList(t)
        | Ty::Table(t)
        | Ty::Columns(t)
        | Ty::Set(t)
        | Ty::Owned(t)
        | Ty::Box(t)
        | Ty::TypeRef(t) => ty_may_contain_fn(t),
        Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) => ty_may_contain_fn(a) || ty_may_contain_fn(b),
        _ => false,
    }
}

fn is_swizzle_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4
        && (s.chars().all(|c| matches!(c, 'w'..='z'))
            || s.chars().all(|c| matches!(c, 'r' | 'g' | 'b' | 'a')))
}

fn has_duplicate_chars(s: &str) -> bool {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        for j in (i + 1)..bytes.len() {
            if bytes[i] == bytes[j] {
                return true;
            }
        }
    }
    false
}

fn check_swizzle(el: VecElem, dim: u8, s: &str) -> Option<Ty> {
    if !is_swizzle_name(s) {
        return None;
    }
    for ch in s.chars() {
        let idx = match ch {
            'x' | 'r' => 0u8,
            'y' | 'g' => 1u8,
            'z' | 'b' => 2u8,
            'w' | 'a' => 3u8,
            _ => return None,
        };
        if idx >= dim {
            return None;
        }
    }
    if s.len() == 1 {
        Some(el.scalar_ty())
    } else {
        Some(Ty::Vec(el, s.len() as u8))
    }
}

fn builtin_cap_spec(name: &str) -> Option<&'static slime_diagnostics::builtins::CapSpec> {
    slime_diagnostics::builtins::cap_spec(name)
}

fn is_cap_runtime_active(name: &str) -> bool {
    builtin_cap_spec(name).is_some_and(|spec| spec.runtime_active)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn nearest_match<'a>(target: &str, candidates: &[&'a str]) -> Option<(&'a str, usize)> {
    candidates
        .iter()
        .copied()
        .map(|cand| (cand, edit_distance(target, cand)))
        .min_by_key(|&(_, dist)| dist)
}

fn find_interpolation_idents(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if bytes.get(i + 1) == Some(&b'{') {
                i += 2;
                continue;
            }
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'}' && bytes[j] != b'{' {
                j += 1;
            }
            if bytes.get(j) == Some(&b'}') && j > start {
                let inner = &s[start..j];
                if is_ident_str(inner) && !out.contains(&inner) {
                    out.push(inner);
                }
                i = j + 1;
                continue;
            }
        } else if bytes[i] == b'}' && bytes.get(i + 1) == Some(&b'}') {
            i += 2;
            continue;
        }
        i += 1;
    }
    out
}

fn is_ident_str(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn extract_provider_cap(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_provider_cap(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

fn eval_const_f64(expr: &HirExpr) -> Option<f64> {
    match &expr.kind {
        HirExprKind::Literal(Literal::Int { text, base, .. }) => {
            u64::from_str_radix(&text.replace('_', ""), base.radix()).ok().map(|n| n as f64)
        }
        HirExprKind::Literal(Literal::Float { text, .. }) => text.replace('_', "").parse::<f64>().ok(),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => eval_const_f64(expr).map(|v| -v),
        _ => None,
    }
}

fn eval_refinement_on_f64(pred: &HirExpr, val: f64) -> Option<bool> {
    match &pred.kind {
        HirExprKind::Binary { op, lhs, rhs } => {
            if *op == BinaryOp::And {
                let l = eval_refinement_on_f64(lhs, val)?;
                let r = eval_refinement_on_f64(rhs, val)?;
                return Some(l && r);
            }
            if *op == BinaryOp::Or {
                let l = eval_refinement_on_f64(lhs, val)?;
                let r = eval_refinement_on_f64(rhs, val)?;
                return Some(l || r);
            }
            let l = if is_self_expr(lhs) {
                val
            } else {
                eval_const_f64(lhs)?
            };
            let r = if is_self_expr(rhs) {
                val
            } else {
                eval_const_f64(rhs)?
            };
            Some(match op {
                BinaryOp::Lt => l < r,
                BinaryOp::Le => l <= r,
                BinaryOp::Gt => l > r,
                BinaryOp::Ge => l >= r,
                BinaryOp::Eq => (l - r).abs() == 0.0,
                BinaryOp::Ne => (l - r).abs() != 0.0,
                _ => return None,
            })
        }
        _ => None,
    }
}

fn is_self_expr(expr: &HirExpr) -> bool {
    matches!(
        &expr.kind,
        HirExprKind::Path { segments, .. } if segments.len() == 1 && segments[0] == "self"
    )
}

fn is_builtin_mutating_method(method: &str) -> bool {
    slime_diagnostics::builtins::is_mutating_builtin_method(method)
}

fn eval_const_i64(expr: &HirExpr) -> Option<i64> {
    match &expr.kind {
        HirExprKind::Literal(Literal::Int { text, base, .. }) => {
            i64::from_str_radix(&text.replace('_', ""), base.radix()).ok()
        }
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            expr,
        } => eval_const_i64(expr).and_then(i64::checked_neg),
        _ => None,
    }
}

type DefaultEdges = HashMap<(DefId, usize), Vec<(DefId, usize, Span)>>;

fn collect_default_omitted_edges(
    hir: &HirModule,
    local_types: &HashMap<LocalId, Ty>,
    expr: &HirExpr,
    out: &mut Vec<(DefId, usize, Span)>,
) {
    let record_call = |callee: DefId, skip_self: bool, args: &[HirCallArg], span: Span, out: &mut Vec<_>| {
        let Some(f) = hir.fns.get(&callee) else {
            return;
        };
        let offset = usize::from(skip_self && !f.params.is_empty());
        let params = &f.params[offset..];
        let mut supplied = vec![false; params.len()];
        let mut pos = 0usize;
        for arg in args {
            let slot = if let Some(label) = &arg.label {
                params.iter().position(|p| p.name == *label)
            } else {
                let s = pos;
                pos += 1;
                Some(s)
            };
            if let Some(i) = slot.filter(|&i| i < params.len()) {
                supplied[i] = true;
            }
        }
        for (i, p) in params.iter().enumerate() {
            if !supplied[i] && p.default.is_some() {
                out.push((callee, offset + i, span));
            }
        }
    };
    let walk_block = |block: &HirBlock, out: &mut Vec<_>| {
        for s in &block.stmts {
            match &s.kind {
                HirStmtKind::Let { init, else_branch, .. } => {
                    collect_default_omitted_edges(hir, local_types, init, out);
                    if let Some(eb) = else_branch {
                        for es in &eb.stmts {
                            if let HirStmtKind::Expr { expr, .. } = &es.kind {
                                collect_default_omitted_edges(hir, local_types, expr, out);
                            }
                        }
                        if let Some(t) = &eb.tail {
                            collect_default_omitted_edges(hir, local_types, t, out);
                        }
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    collect_default_omitted_edges(hir, local_types, target, out);
                    collect_default_omitted_edges(hir, local_types, value, out);
                }
                HirStmtKind::Expr { expr, .. } => {
                    collect_default_omitted_edges(hir, local_types, expr, out);
                }
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(t) = &block.tail {
            collect_default_omitted_edges(hir, local_types, t, out);
        }
    };
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            collect_default_omitted_edges(hir, local_types, callee, out);
            for a in args {
                collect_default_omitted_edges(hir, local_types, &a.value, out);
            }
            if let HirExprKind::Path { res: Resolution::Def(did), .. } = &callee.kind {
                record_call(*did, false, args, expr.span, out);
            }
        }
        HirExprKind::MethodCall { base, method, args, .. } => {
            collect_default_omitted_edges(hir, local_types, base, out);
            for a in args {
                collect_default_omitted_edges(hir, local_types, &a.value, out);
            }
            let target = match &base.kind {
                HirExprKind::Path { res: Resolution::Def(did), .. } => Some((*did, false)),
                HirExprKind::Path { res: Resolution::Local(lid), .. } => match local_types.get(lid) {
                    Some(Ty::Named(did, _)) => Some((*did, true)),
                    _ => None,
                },
                _ => None,
            };
            if let Some((owner, skip_self)) = target {
                if let Some(&mid) = hir
                    .inherent_methods
                    .get(&(owner, method.clone()))
                    .or_else(|| hir.trait_impl_methods.get(&(owner, method.clone())).map(|(_, f)| f))
                {
                    record_call(mid, skip_self, args, expr.span, out);
                }
            }
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break(Some(e)) => collect_default_omitted_edges(hir, local_types, e, out),
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index { base: lhs, index: rhs }
        | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
            collect_default_omitted_edges(hir, local_types, lhs, out);
            collect_default_omitted_edges(hir, local_types, rhs, out);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start { collect_default_omitted_edges(hir, local_types, s, out); }
            if let Some(e) = end { collect_default_omitted_edges(hir, local_types, e, out); }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es { collect_default_omitted_edges(hir, local_types, e, out); }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_default_omitted_edges(hir, local_types, k, out);
                collect_default_omitted_edges(hir, local_types, v, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields { collect_default_omitted_edges(hir, local_types, e, out); }
            if let Some(r) = rest { collect_default_omitted_edges(hir, local_types, r, out); }
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => walk_block(b, out),
        HirExprKind::If { cond, then_branch, else_branch } => {
            collect_default_omitted_edges(hir, local_types, cond, out);
            walk_block(then_branch, out);
            if let Some(eb) = else_branch { collect_default_omitted_edges(hir, local_types, eb, out); }
        }
        HirExprKind::While { cond, body } => {
            collect_default_omitted_edges(hir, local_types, cond, out);
            walk_block(body, out);
        }
        HirExprKind::For { iter, body, .. } => {
            collect_default_omitted_edges(hir, local_types, iter, out);
            walk_block(body, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_default_omitted_edges(hir, local_types, scrutinee, out);
            for a in arms {
                if let Some(g) = &a.guard { collect_default_omitted_edges(hir, local_types, g, out); }
                collect_default_omitted_edges(hir, local_types, &a.body, out);
            }
        }
        HirExprKind::Assert { cond, message } => {
            collect_default_omitted_edges(hir, local_types, cond, out);
            if let Some(m) = message { collect_default_omitted_edges(hir, local_types, m, out); }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers { collect_default_omitted_edges(hir, local_types, p, out); }
            walk_block(body, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_default_omitted_edges(hir, local_types, inner, out);
                }
            }
        }
        HirExprKind::ComptimeFor { body, .. } => walk_block(body, out),
        _ => {}
    }
}

fn collect_pat_locals(pat: &HirPattern, out: &mut HashSet<LocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            out.insert(*local);
            if let Some(inner) = subpattern {
                collect_pat_locals(inner, out);
            }
        }
        HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) | HirPatternKind::Tuple(ps) | HirPatternKind::TupleStruct { fields: ps, .. } => {
            for p in ps {
                collect_pat_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. } => {
            for f in fields {
                if let Some(lid) = f.shorthand_local {
                    out.insert(lid);
                }
                if let Some(ref p) = f.pattern {
                    collect_pat_locals(p, out);
                }
            }
        }
        HirPatternKind::EnumShorthand { payload, .. } => match payload {
            HirEnumPatPayload::Unit => {}
            HirEnumPatPayload::Tuple(ps) => {
                for p in ps {
                    collect_pat_locals(p, out);
                }
            }
            HirEnumPatPayload::Struct { fields, .. } => {
                for f in fields {
                    if let Some(lid) = f.shorthand_local {
                        out.insert(lid);
                    }
                    if let Some(ref p) = f.pattern {
                        collect_pat_locals(p, out);
                    }
                }
            }
        },
        _ => {}
    }
}

fn collect_block_free_locals(
    block: &HirBlock,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    let mut local_bound = bound.clone();
    for s in &block.stmts {
        match &s.kind {
            HirStmtKind::Let { pattern, init, else_branch, .. } => {
                collect_expr_free_locals(init, &local_bound, out);
                if let Some(block) = else_branch { collect_block_free_locals(block, &local_bound, out); }
                collect_pat_locals(pattern, &mut local_bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_expr_free_locals(target, &local_bound, out);
                collect_expr_free_locals(value, &local_bound, out);
            }
            HirStmtKind::Expr { expr, .. } => collect_expr_free_locals(expr, &local_bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(ref t) = block.tail {
        collect_expr_free_locals(t, &local_bound, out);
    }
}

pub(super) fn collect_expr_free_locals(
    expr: &HirExpr,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if !bound.contains(lid) {
                out.push((*lid, expr.span));
            }
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_expr_free_locals(e, bound, out),
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_free_locals(s, bound, out);
            }
            if let Some(e) = end {
                collect_expr_free_locals(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_expr_free_locals(value, bound, out);
            collect_expr_free_locals(count, bound, out);
        }
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for arg in args {
                collect_expr_free_locals(&arg.value, bound, out);
            }
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_expr_free_locals(k, bound, out);
                collect_expr_free_locals(v, bound, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_free_locals(p, bound, out);
            }
            collect_block_free_locals(body, bound, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_expr_free_locals(inner, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut nb = bound.clone();
            nb.insert(*binder);
            collect_block_free_locals(body, &nb, out);
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_free_locals(lhs, bound, out);
            collect_expr_free_locals(rhs, bound, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_expr_free_locals(callee, bound, out);
            for a in args {
                collect_expr_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_expr_free_locals(base, bound, out);
            for a in args {
                collect_expr_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_free_locals(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_free_locals(e, bound, out);
            }
            if let Some(r) = rest {
                collect_expr_free_locals(r, bound, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => collect_block_free_locals(b, bound, out),
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_free_locals(cond, bound, out);
            collect_block_free_locals(then_branch, bound, out);
            if let Some(eb) = else_branch {
                collect_expr_free_locals(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_expr_free_locals(cond, bound, out);
            collect_block_free_locals(body, bound, out);
        }
        HirExprKind::For {
            binders,
            iter,
            body,
        } => {
            collect_expr_free_locals(iter, bound, out);
            let mut nb = bound.clone();
            for (_, p) in binders {
                collect_pat_locals(p, &mut nb);
            }
            collect_block_free_locals(body, &nb, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_expr_free_locals(scrutinee, bound, out);
            for a in arms {
                let mut nb = bound.clone();
                collect_pat_locals(&a.pattern, &mut nb);
                if let Some(ref g) = a.guard {
                    collect_expr_free_locals(g, &nb, out);
                }
                collect_expr_free_locals(&a.body, &nb, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut nb = bound.clone();
            for (_, p, _) in params {
                collect_pat_locals(p, &mut nb);
            }
            collect_expr_free_locals(body, &nb, out);
        }
        HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
            collect_expr_free_locals(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_expr_free_locals(cond, bound, out);
            if let Some(m) = message {
                collect_expr_free_locals(m, bound, out);
            }
        }
        _ => {}
    }
}

fn place_root_in_expr(e: &HirExpr) -> Option<(LocalId, Span)> {
    match &e.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => Some((*lid, e.span)),
        HirExprKind::Field { base, .. }
        | HirExprKind::FieldProject { base, .. }
        | HirExprKind::Index { base, .. } => {
            place_root_in_expr(base)
        }
        _ => None,
    }
}

fn collect_block_mut_free_locals(
    block: &HirBlock,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    let mut b = bound.clone();
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                collect_expr_mut_free_locals(init, &b, out);
                if let Some(eb) = else_branch {
                    collect_block_mut_free_locals(eb, &b, out);
                }
                collect_pat_locals(pattern, &mut b);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some((lid, sp)) = place_root_in_expr(target) {
                    if !b.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                        out.push((lid, sp));
                    }
                }
                collect_expr_mut_free_locals(target, &b, out);
                collect_expr_mut_free_locals(value, &b, out);
            }
            HirStmtKind::Expr { expr, .. } => collect_expr_mut_free_locals(expr, &b, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_mut_free_locals(tail, &b, out);
    }
}

pub(super) fn collect_expr_mut_free_locals(
    expr: &HirExpr,
    bound: &HashSet<LocalId>,
    out: &mut Vec<(LocalId, Span)>,
) {
    match &expr.kind {
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_expr_mut_free_locals(e, bound, out),
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_mut_free_locals(s, bound, out);
            }
            if let Some(e) = end {
                collect_expr_mut_free_locals(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_expr_mut_free_locals(value, bound, out);
            collect_expr_mut_free_locals(count, bound, out);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_expr_mut_free_locals(k, bound, out);
                collect_expr_mut_free_locals(v, bound, out);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_expr_mut_free_locals(p, bound, out);
            }
            collect_block_mut_free_locals(body, bound, out);
        }
        HirExprKind::FormatString { parts } => {
            for p in parts {
                if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                    collect_expr_mut_free_locals(inner, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut nb = bound.clone();
            nb.insert(*binder);
            collect_block_mut_free_locals(body, &nb, out);
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_mut_free_locals(lhs, bound, out);
            collect_expr_mut_free_locals(rhs, bound, out);
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_expr_mut_free_locals(callee, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                        if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                            out.push((lid, sp));
                        }
                    }
                }
                collect_expr_mut_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall {
            base, method, args, ..
        } => {
            if is_builtin_mutating_method(method) {
                if let Some((lid, sp)) = place_root_in_expr(base) {
                    if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                        out.push((lid, sp));
                    }
                }
            }
            collect_expr_mut_free_locals(base, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some((lid, sp)) = place_root_in_expr(&a.value) {
                        if !bound.contains(&lid) && !out.iter().any(|(x, _)| *x == lid) {
                            out.push((lid, sp));
                        }
                    }
                }
                collect_expr_mut_free_locals(&a.value, bound, out);
            }
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_expr_mut_free_locals(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_expr_mut_free_locals(e, bound, out);
            }
            if let Some(r) = rest {
                collect_expr_mut_free_locals(r, bound, out);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => {
            collect_block_mut_free_locals(b, bound, out)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_expr_mut_free_locals(cond, bound, out);
            collect_block_mut_free_locals(then_branch, bound, out);
            if let Some(eb) = else_branch {
                collect_expr_mut_free_locals(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body } => {
            collect_expr_mut_free_locals(cond, bound, out);
            collect_block_mut_free_locals(body, bound, out);
        }
        HirExprKind::For {
            binders,
            iter,
            body,
        } => {
            collect_expr_mut_free_locals(iter, bound, out);
            let mut nb = bound.clone();
            for (_, p) in binders {
                collect_pat_locals(p, &mut nb);
            }
            collect_block_mut_free_locals(body, &nb, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_expr_mut_free_locals(scrutinee, bound, out);
            for a in arms {
                let mut nb = bound.clone();
                collect_pat_locals(&a.pattern, &mut nb);
                if let Some(ref g) = a.guard {
                    collect_expr_mut_free_locals(g, &nb, out);
                }
                collect_expr_mut_free_locals(&a.body, &nb, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut nb = bound.clone();
            for (_, p, _) in params {
                collect_pat_locals(p, &mut nb);
            }
            collect_expr_mut_free_locals(body, &nb, out);
        }
        HirExprKind::Return(Some(e)) | HirExprKind::Break(Some(e)) => {
            collect_expr_mut_free_locals(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_expr_mut_free_locals(cond, bound, out);
            if let Some(m) = message {
                collect_expr_mut_free_locals(m, bound, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod same_bindings_tests {
    use super::*;
    use slime_diagnostics::FileId;
    use slime_hir::{lower_module, ModuleId};
    use slime_syntax::parse;

    #[test]
    fn rekeyed_trait_objects_follow_the_trait_definition() {
        let old = DefId(3);
        let new = DefId(7);
        let objects = |id| Ty::Tuple(vec![Ty::DynTrait(id), Ty::BoxDyn(id)]);
        let remap = HashMap::from([(old, new)]);
        assert_eq!(remap_nominal_ty(&objects(old), &remap), Some(objects(new)));
        for ty in [Ty::DynTrait(old), Ty::BoxDyn(old)] {
            assert_eq!(remap_nominal_ty(&ty, &HashMap::new()), None);
        }
        let constructor = Ty::TypeRef(Box::new(Ty::BoxDyn(BOX_CONSTRUCTOR)));
        assert_eq!(remap_nominal_ty(&constructor, &remap), Some(constructor));
    }

    #[test]
    fn retained_generic_call_with_foreign_array_length_requires_a_fresh_check() {
        let src = "fn inspect<T>(x: T) {}\nfn caller(x: [i32; 4]) { inspect(x) }";
        let hir = lower_module(ModuleId(0), &parse(FileId(0), src).module);
        let mut old = check_module(&hir);
        assert!(!old.diagnostics.has_errors());
        let mut prior = TypeCtx::new();
        let Ty::Infer(length) = prior.fresh(InferKind::Const) else { unreachable!() };
        let args = old.call_type_args.values_mut().next().expect("generic call");
        let Ty::Array(_, len) = &mut args[0] else { panic!("expected an array") };
        *len = Some(ConstLen::Infer(length));

        let remap = hir.defs.iter().map(|d| (d.id, d.id)).collect();
        let caller = &hir.fns[&hir.symbols["caller"]];
        let reuse = [(caller.def_id, caller.node_ids.clone(), caller.node_ids.clone())];
        assert!(try_check_module_incremental_rekeyed(&hir, &old, &reuse, &remap).is_none());
        let outcome = try_check_module_incremental_owned(&hir, old.clone(), &reuse, Some(&remap));
        let OwnedCheckOutcome::Fallback(previous) = outcome else { panic!("expected fallback") };
        assert_eq!(previous.call_type_args, old.call_type_args);
    }

    #[test]
    fn same_bindings_retained_generic_call_uses_its_original_arguments_after_a_shift() {
        let before = "fn publish<T>(x: T) {}\nfn caller(s: str) { publish(s) }";
        let after = before.replace("{}", "{ let lock = Lock.new(x) }");
        let old = lower_module(ModuleId(0), &parse(FileId(0), before).module);
        let new = lower_module(ModuleId(0), &parse(FileId(0), &after).module);
        let previous = check_module(&old);
        assert!(!previous.diagnostics.has_errors());
        let mut cache = build_sig_cache(&old, previous.pointer_width);
        let changed = new.symbols["publish"];
        let caller = new.symbols["caller"];
        let from = old.fns[&caller].node_ids.clone();
        let to = new.fns[&caller].node_ids.clone();
        let delta = i64::from(to.start) - i64::from(from.start);
        assert_ne!(delta, 0);
        let outcome = check_module_same_bindings_owned(
            &new, previous, &mut cache, &[changed], &[changed], false, &[(caller, from, to)], &[], delta,
        );
        let OwnedCheckOutcome::WithErrors { current, .. } = outcome else { panic!("expected a Send error") };
        let fresh = check_module(&new);
        assert_eq!(fresh.diagnostics.as_slice()[0].code.map(|code| code.as_str()), Some("E0425"));
        assert_eq!(current.diagnostics, fresh.diagnostics);
        assert_eq!(current.call_type_args, fresh.call_type_args);
    }

    #[test]
    fn empty_rechecked_ranges_still_clears_stale_entries_at_zero_hir_delta() {
        let before = "fn id<T>(x: T) -> T { x }\nfn caller(x: i32) -> i32 { id(x) }\n";
        let after = "fn id<T>(x: T) -> T { x }\nfn caller(x: i32) -> i32 { x + 0 }\n";
        let p0 = parse(FileId(0), before);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        assert!(!c0.call_type_args.is_empty());
        let mut sigs = build_sig_cache(&h0, PointerWidth::W64);

        let p1 = parse(FileId(0), after);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let cold = check_module_for_target(&h1, PointerWidth::W64);
        assert!(cold.call_type_args.is_empty());

        let id_fn = h1.fns.values().find(|f| f.name == "id").expect("id fn");
        let caller_fn = h1
            .fns
            .values()
            .find(|f| f.name == "caller")
            .expect("caller fn");
        let id_old = h0
            .fns
            .values()
            .find(|f| f.name == "id")
            .expect("old id")
            .node_ids
            .clone();
        let reusable = vec![(id_fn.def_id, id_old, id_fn.node_ids.clone())];
        let OwnedCheckOutcome::Clean(warm) = check_module_same_bindings_owned(
            &h1,
            c0,
            &mut sigs,
            &[caller_fn.def_id],
            &[caller_fn.def_id],
            false,
            &reusable,
            &[],
            0,
        ) else {
            panic!("expected clean incremental check");
        };
        assert_eq!(warm.call_type_args, cold.call_type_args);
        assert_eq!(warm.expr_types, cold.expr_types);
    }

    #[test]
    fn same_bindings_owned_emits_diagnostics_in_def_id_order() {
        let before = "fn retired() -> u32 { 0u32 }\n@copy pub struct Item { pub value: u32 }\nfn item() -> Option<Item> { Some(Item { value: 7u32 }) }\nfn read() -> u32 { match item() { Some(v) => v.value, None => 0u32 } }\n";
        let after = before.replace("fn item() -> Option<Item>", "fn item() -> Item");
        let p0 = parse(FileId(0), before);
        let h0 = lower_module(ModuleId(0), &p0.module);
        let c0 = check_module_for_target(&h0, PointerWidth::W64);
        let mut sigs = build_sig_cache(&h0, PointerWidth::W64);

        let p1 = parse(FileId(0), &after);
        let h1 = lower_module(ModuleId(0), &p1.module);
        let cold = check_module_for_target(&h1, PointerWidth::W64);
        assert_eq!(cold.diagnostics.len(), 4);

        fn find_fn<'a>(m: &'a HirModule, name: &str) -> &'a HirFn {
            m.fns
                .values()
                .find(|f| f.name == name)
                .expect("expected function")
        }
        let retired_old = find_fn(&h0, "retired").node_ids.clone();
        let retired_new = find_fn(&h1, "retired");
        let item_id = find_fn(&h1, "item").def_id;
        let read_id = find_fn(&h1, "read").def_id;
        assert!(item_id < read_id);

        let reusable = vec![(retired_new.def_id, retired_old, retired_new.node_ids.clone())];
        let OwnedCheckOutcome::WithErrors { current, .. } = check_module_same_bindings_owned(
            &h1,
            c0,
            &mut sigs,
            &[item_id],
            &[read_id, item_id],
            true,
            &reusable,
            &[],
            0,
        ) else {
            panic!("expected diagnostic-bearing incremental check");
        };
        assert_eq!(current.diagnostics, cold.diagnostics);
    }
}
