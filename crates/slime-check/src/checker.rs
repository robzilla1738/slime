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
#[path = "closures/mod.rs"]
mod closures;
#[path = "calls/mod.rs"]
mod calls;
#[path = "cleanup/mod.rs"]
pub(crate) mod cleanup;
#[path = "checker/access.rs"]
mod access;
#[path = "checker/expr.rs"]
mod expr;
#[path = "checker/incremental.rs"]
mod incremental;
#[path = "checker/items.rs"]
mod items;
#[path = "checker/ownership.rs"]
mod ownership;
#[path = "checker/patterns.rs"]
mod patterns;
#[path = "derive.rs"]
mod derive;
#[path = "effects/mod.rs"]
mod effects;
#[path = "errors/mod.rs"]
mod errors;
#[path = "generics/mod.rs"]
pub(crate) mod generics;
#[path = "gpu_resources.rs"]
mod gpu_resources;
#[path = "iteration/mod.rs"]
mod iteration;
#[path = "layout/mod.rs"]
mod layout;
#[path = "linear.rs"]
mod linear;
#[path = "linear_state.rs"]
mod linear_state;
#[path = "loan_flow.rs"]
mod loan_flow;
#[path = "numeric/mod.rs"]
mod numeric;
#[path = "output/mod.rs"]
mod output;
pub use output::{infer_hir_contract, infer_hir_contracts, infer_hir_contracts_with_check, infer_type_transfer, transfer_obligations_for_hir_fn};
#[path = "t10.rs"]
mod t10;
#[path = "t12.rs"]
mod t12;
#[path = "traits/mod.rs"]
mod traits;
#[path = "transfer.rs"]
mod transfer;
pub use transfer::TransferFacts;
#[path = "t13_t14_t20_t21.rs"]
mod t13_t14_t20_t21;
pub use t13_t14_t20_t21::validate_embed_path;
#[path = "targets/mod.rs"]
mod targets;
#[path = "view_fields.rs"]
mod view_fields;
#[path = "views/mod.rs"]
mod views;

use crate::exhaust::check_match_exhaustiveness;
use crate::ty::{subst_ty, ConstLen, FloatTy, InferKind, IntTy, Ty, TypeCtx, VecElem};

pub use slime_hir::{Edition, PointerWidth};
pub use views::{infer_fn_return_loans, ReturnLoanInfo};
pub use incremental::{
    build_sig_cache, check_module_incremental, check_module_same_bindings_owned,
    check_module_tracking_calls, try_check_module_incremental_owned,
    try_check_module_incremental_rekeyed, CheckSigCache, DirectCalls, DirectSites,
    OwnedCheckOutcome,
};
pub(crate) use incremental::{remap_nominal_ty, BOX_CONSTRUCTOR};
pub use errors::missing_argument;
pub use generics::resolve_hir_type;
use generics::self_type_for_def;
use effects::inference as t11;
use effects::{builtin_cap_spec, extract_provider_cap};
use errors::{nearest_match, pattern_name};
use layout::{contains_view, ty_may_contain_fn, PlacePath, PlaceProj, col_name_sets_overlap};
use numeric::{check_swizzle, eval_const_i64, has_duplicate_chars, is_swizzle_name, op_to_bin, IntegerLiteral};
use traits::subst_trait_self_sig;
pub(crate) use closures::{collect_expr_free_locals, collect_expr_mut_free_locals, collect_pat_locals};
pub(crate) use calls::is_builtin_mutating_method;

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
    /// Concrete return types inferred for `-> impl Trait` functions, keyed by function `DefId`.
    pub opaque_returns: Option<Box<HashMap<DefId, Ty>>>,
}

fn exclusive_slice_init(hir: &HirModule, types: &HirIdMap<Ty>, expr: &HirExpr) -> bool {
    if matches!(&expr.kind, HirExprKind::Index { index, .. } if matches!(index.kind, HirExprKind::Range { .. })) {
        return matches!(types.get(&expr.id), Some(Ty::MutView(inner)) if matches!(**inner, Ty::Slice(_)));
    }
    let HirExprKind::MethodCall { base, method, .. } = &expr.kind else { return false };
    method == "as_mut_slice"
        && views::collection_return_loan(hir, types, base, method, types.get(&expr.id)) == Some(true)
}

impl CheckResult {
    /// Resolve a checked bound after monomorphization, using the same
    /// coherence rules as the checker. Parameterized traits require their
    /// separate trait arguments and cannot be selected by receiver alone.
    pub fn concrete_bound_method(
        &self,
        hir: &HirModule,
        call: HirId,
        receiver: &Ty,
        method: &str,
        caller_args: &[Ty],
    ) -> Option<(DefId, Vec<Ty>)> {
        let trait_id = *self.call_trait_ids.get(&call)?;
        let count = hir.traits.get(&trait_id)?.generics.len();
        let args = self.call_type_args.get(&call).map_or(&[][..], |a| a.as_slice());
        let trait_args: Vec<_> = args.get(..count)?.iter()
            .map(|arg| crate::ty::subst_ty(arg, caller_args)).collect();
        let (implementation, args) = traits::coherence::find_matching_impl(
            hir, receiver, trait_id, &trait_args, &Default::default(),
        )?;
        let id = implementation.methods.iter().copied()
            .find(|mid| hir.fns.get(mid).is_some_and(|f| f.name == method))?;
        Some((id, args))
    }

    /// Whether the initializer produces a built-in exclusive slice loan.
    pub fn is_exclusive_slice_init(&self, hir: &HirModule, expr: &HirExpr) -> bool {
        exclusive_slice_init(hir, &self.expr_types, expr)
    }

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

// Recursive argument checks retain the signature while mutating the
// checker. Sharing keeps CheckSigCache thread-safe across revisions.
type SharedSignature = std::sync::Arc<FnSigInfo>;

#[derive(Clone)]
struct FnSigInfo {
    has_receiver: bool,
    params: Vec<(String, ParamMode, Ty, bool /* has_default */, Option<HirExpr>)>,
    ret: Ty,
    return_loans: views::ReturnLoanInfo,
    needs: Vec<String>,
    num_generics: usize,
    impl_generics_count: usize,
    generic_bounds: Vec<Vec<traits::ResolvedBound>>,
}

pub(super) type ClosureCaptures = (Vec<(LocalId, Span)>, Vec<(LocalId, Span)>);

struct LoopEntry {
    label: Option<String>,
    result: Option<(Ty, bool)>,
    /// The iteration's binders and body locals do not survive a jump.
    outer_scope: usize,
    /// Branch joins discard diverging arms. Keep the moves that reach
    /// this loop's exit or next iteration, even across nested matches.
    break_moves: HashMap<LocalId, Span>,
    continue_moves: HashMap<LocalId, Span>,
}

impl LoopEntry {
    fn new(label: Option<String>, result: Option<Ty>, outer_scope: usize) -> Self {
        Self {
            label,
            result: result.map(|ty| (ty, false)),
            outer_scope,
            break_moves: HashMap::new(),
            continue_moves: HashMap::new(),
        }
    }
}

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
    deferred_bounds: Vec<traits::DeferredBound>,
    transfer_owner: Option<(DefId, u32, u32)>,
    transfers: TransferFacts,
    call_trait_ids: HirIdMap<DefId>,
    local_types: HashMap<LocalId, Ty>,
    fn_sigs: HashMap<DefId, SharedSignature>,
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
    /// First step-local binding and closure depth of the innermost forks expression.
    fork_scope: Option<(usize, usize)>,
    cur_fn_has_on_cancel: bool,
    is_trusted: bool,
    embed_root: Option<std::path::PathBuf>,
    embed_requests: HashSet<EmbedRequest>,
    inferred_caps: HashMap<DefId, std::collections::BTreeSet<String>>,
    /// Active mutable loop iterations (Law of Exclusivity §2.4).
    active_mut_iters: Vec<ActiveMutIter>,
    /// Straight-line moved non-Copy locals.
    moved_locals: HashMap<LocalId, Span>,
    // Pattern locals that refer to a read-mode Option or Result parameter.
    sum_bindings: HashMap<LocalId, usize>,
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
    /// Active loops, from outermost to innermost.
    loops: Vec<LoopEntry>,
    /// Active `defer`/`errdefer` bodies storing enclosing loop depth.
    defer_scopes: Vec<usize>,
    /// True if the current `-> Iter<T>` function body executed a `yield`.
    saw_yield: bool,
    /// When type-checking `for x in gen(...)`, permits that exact generator call expression.
    allow_generator_call_id: Option<HirId>,
    /// Cached flag: true iff any struct or enum in this module carries `@linear`.
    module_has_linear: bool,
    cleanup_index: cleanup::CleanupIndex,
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
    opaque_returns: HashMap<DefId, Ty>,
    opaque_exprs: HashMap<HirId, Vec<(Option<DefId>, String, Span)>>,
    opaque_locals: HashMap<LocalId, Vec<(Option<DefId>, String, Span)>>,
    /// Index of conditional sibling groups and package feature rules.
    target_guards: targets::TargetGuardIndex,
    /// Effective condition assumed true at the current point in the body being checked.
    active_when_cond: slime_syntax::targets::TargetCond,
}


impl<'a> Checker<'a> {
    pub(crate) fn new(hir: &'a HirModule, pointer_width: PointerWidth) -> Self {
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
            deferred_bounds: Vec::new(),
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
            fork_scope: None,
            cur_fn_has_on_cancel: false,
            is_trusted: hir.attrs.is_trusted,
            embed_root: None,
            embed_requests: HashSet::new(),
            inferred_caps: t11::infer_private_uses(hir),
            active_mut_iters: Vec::new(),
            moved_locals: HashMap::new(),
            sum_bindings: HashMap::new(),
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
            defer_scopes: Vec::new(),
            saw_yield: false,
            allow_generator_call_id: None,
            module_has_linear,
            cleanup_index: cleanup::CleanupIndex::collect(hir),
            saw_gpu_dispatch: false,
            coerced_string_literals: HashSet::new(),
            coerced_vec_literals: HashSet::new(),
            comptime_env: HashMap::new(),
            reflected_types: HashMap::new(),
            extern_lends: HashMap::new(),
            opaque_returns: HashMap::new(),
            opaque_exprs: HashMap::new(),
            opaque_locals: HashMap::new(),
            target_guards: targets::TargetGuardIndex::build(hir),
            active_when_cond: slime_syntax::targets::TargetCond::Bool(true),
        }
    }
    pub(crate) fn finish(self) -> CheckResult {
        let run_gpu = self.saw_gpu_dispatch;
        self.finish_with_gpu_check(run_gpu, None)
    }
    pub(crate) fn finish_with_gpu_check(mut self, run_gpu: bool, previous: Option<&CheckResult>) -> CheckResult {
        let pointer_width = self.pointer_width;
        self.finish_deferred_bounds();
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
            opaque_returns: (!self.opaque_returns.is_empty())
                .then(|| Box::new(self.opaque_returns)),
        }
    }
    pub(crate) fn lower_hir_type(&self, hty: &HirType) -> Ty {
        resolve_hir_type(self.hir, hty)
    }
}
