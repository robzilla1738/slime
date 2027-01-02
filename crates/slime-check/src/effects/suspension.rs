//! L06 composable resource-effect, allocation, and suspension analysis.
//!
//! Propagates capability rows, allocation, and `RealTimeSafe` / `MayPark` /
//! `WorkerBlocking` / `Unknown` requirements context-sensitively through
//! closures (with lexical capture environments), mutable callback reassignments,
//! local callback aliases, and higher-order call chains with full chain witnesses.
//! Also enforces `Console` in `Edition::V05` with default grants on `main` and `test`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use slime_diagnostics::{Applicability, Diagnostic, Span, Suggestion};
use slime_hir::{
    BuiltinSym, DefId, HirBlock, HirCallArg, HirExpr, HirExprKind, HirFn, HirPatternKind,
    HirStmtKind, HirTypeKind, LocalId, Resolution,
};
use slime_mir::no_alloc::ExecutionClass;
use slime_syntax::Edition;

use super::super::Checker;
use super::inference::parse_cap_binding;
use super::providers::{effect_param_names, record_callable_binding, CallableEnv};
use crate::ty::Ty;

/// Inferred allocation class for an expression or function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum AllocClass {
    NoAlloc,
    MayAlloc,
    Unknown,
}

/// Aggregated effect row with shortest-witness call chains.
#[derive(Clone, Debug)]
pub(crate) struct EffectRow {
    pub(crate) caps: BTreeSet<String>,
    pub(crate) cap_witness: BTreeMap<String, (Vec<String>, Span)>,
    pub(crate) alloc: AllocClass,
    pub(crate) alloc_witness: Option<(String, Vec<String>, Span)>,
    pub(crate) suspend: ExecutionClass,
    pub(crate) suspend_witness: Option<(String, Vec<String>, Span)>,
}

impl Default for EffectRow {
    fn default() -> Self {
        Self {
            caps: BTreeSet::new(),
            cap_witness: BTreeMap::new(),
            alloc: AllocClass::NoAlloc,
            alloc_witness: None,
            suspend: ExecutionClass::RealTimeSafe,
            suspend_witness: None,
        }
    }
}

impl EffectRow {
    fn note_cap(&mut self, cap: String, chain: Vec<String>, span: Span) {
        if self.caps.insert(cap.clone()) {
            self.cap_witness.insert(cap, (chain, span));
        }
    }

    fn note_alloc(&mut self, class: AllocClass, reason: &str, chain: Vec<String>, span: Span) {
        if class > self.alloc {
            self.alloc = class;
            self.alloc_witness = Some((reason.to_owned(), chain, span));
        }
    }

    fn note_suspend(
        &mut self,
        class: ExecutionClass,
        reason: &str,
        chain: Vec<String>,
        span: Span,
    ) {
        if class > self.suspend {
            self.suspend = class;
            self.suspend_witness = Some((reason.to_owned(), chain, span));
        }
    }
}

#[derive(Clone)]
enum BoundCallable<'h> {
    Named(DefId),
    Closure(&'h HirExpr, HashMap<LocalId, Vec<BoundCallable<'h>>>),
    Unknown,
}

struct WalkCtx<'c, 'h> {
    checker: &'c Checker<'h>,
    env: HashMap<LocalId, Vec<BoundCallable<'h>>>,
    provided_caps: BTreeSet<String>,
    fixed_clock: bool,
    chain: Vec<String>,
    active_fns: HashSet<DefId>,
    active_closures: HashSet<slime_hir::HirId>,
}

/// Scans an expression's direct and transitively invoked effect row, seeded with
/// enclosing lexical callable bindings.
pub(crate) fn scan_expr_effects_with_env<'h>(
    checker: &Checker<'h>,
    expr: &'h HirExpr,
    callable_env: &CallableEnv<'h>,
) -> EffectRow {
    let mut seed_env: HashMap<LocalId, Vec<BoundCallable<'h>>> = HashMap::new();
    for (&lid, exprs) in callable_env {
        let mut bound = Vec::new();
        for e in exprs {
            if let HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } = &e.kind
            {
                bound.push(BoundCallable::Named(*did));
            }
        }
        if !bound.is_empty() {
            seed_env.insert(lid, bound);
        }
    }
    // Second pass captures enclosing named and previously captured closure bindings.
    let snapshot_base = seed_env.clone();
    for (&lid, exprs) in callable_env {
        for e in exprs {
            if matches!(e.kind, HirExprKind::Closure { .. }) {
                let mut captured = snapshot_base.clone();
                captured.remove(&lid);
                for (other_lid, other_bound) in &seed_env {
                    if *other_lid != lid {
                        captured.entry(*other_lid).or_insert_with(|| other_bound.clone());
                    }
                }
                seed_env
                    .entry(lid)
                    .or_default()
                    .push(BoundCallable::Closure(e, captured));
            }
        }
    }
    let mut ctx = WalkCtx {
        checker,
        env: seed_env,
        provided_caps: BTreeSet::new(),
        fixed_clock: false,
        chain: Vec::new(),
        active_fns: HashSet::new(),
        active_closures: HashSet::new(),
    };
    let mut row = EffectRow::default();
    ctx.expr(expr, &mut row);
    row
}

/// Runs L06's full higher-order effect checks across `checker.hir`:
/// 1. `@real_time` and `@may_park` validation with full call chains.
/// 2. Pure exported callback bounds (`pub fn hof(cb: fn() -> T)` rejects effectful callbacks,
///    including closures bound to locals and HOFs called through local aliases).
/// 3. `Edition::V05` `Console` effect enforcement (`main`/`test` granted by default).
pub(crate) fn check_module_effects(checker: &mut Checker<'_>) {
    let mut diags = Vec::new();
    let fns: Vec<&HirFn> = checker.hir.fns.values().collect();
    for f in fns {
        let Some(body) = &f.body else { continue };
        let is_entry = f.name == "main" && f.owner.is_none() && f.trait_id.is_none();

        if f.attrs.is_real_time || f.attrs.is_may_park {
            let row = analyze_fn(checker, f);
            emit_execution_class_diags(f, &row, &mut diags);
        }

        check_call_callback_bounds(checker, f, body, &mut diags);

        if checker.edition == Edition::V05 && !is_entry {
            let row = analyze_fn(checker, f);
            if row.caps.contains("Console")
                && !f.needs.iter().any(|c| c == "Console")
                && (f.vis.is_pub() || f.attrs.export.is_some())
            {
                let (chain, span) = row
                    .cap_witness
                    .get("Console")
                    .cloned()
                    .unwrap_or_else(|| (vec![f.name.clone()], f.span));
                let mut diag = Diagnostic::error(format!(
                    "public function `{}` requires explicit `uses {{ Console }}` at package boundary",
                    f.name
                ))
                .with_code("E0315")
                .with_primary(span, "requires capability `Console`")
                .with_help(format!(
                    "add `uses {{ Console }}` to `pub fn {}` (path: {})",
                    f.name,
                    chain.join(" -> ")
                ));
                let insert_at = Span::new(body.span.file, body.span.start, body.span.start);
                if f.needs.is_empty() {
                    diag = diag.with_suggestion(Suggestion {
                        span: insert_at,
                        replacement: "uses { Console } ".to_owned(),
                        message: "insert `uses { Console }`".to_owned(),
                        applicability: Applicability::MachineApplicable,
                    });
                } else {
                    diag = diag.with_suggestion(Suggestion {
                        span: insert_at,
                        replacement: String::new(),
                        message: format!(
                            "append `Console` to `uses {{ {}, Console }}`",
                            f.needs.join(", ")
                        ),
                        applicability: Applicability::MaybeIncorrect,
                    });
                }
                diags.push(diag);
            }
        }
    }

    for t in &checker.hir.tests {
        let mut env = CallableEnv::new();
        check_call_callback_bounds_block(checker, &t.body, &mut env, &mut diags);
    }

    checker.diagnostics.extend(diags);
}

fn analyze_fn(checker: &Checker<'_>, f: &HirFn) -> EffectRow {
    let mut row = EffectRow::default();
    let Some(body) = &f.body else { return row };
    let mut ctx = WalkCtx {
        checker,
        env: HashMap::new(),
        provided_caps: BTreeSet::new(),
        fixed_clock: false,
        chain: vec![f.name.clone()],
        active_fns: HashSet::from([f.def_id]),
        active_closures: HashSet::new(),
    };
    ctx.block(body, &mut row);
    for (_, drop_fn, provided) in crate::checker::cleanup::collect_hir_drop_callees_with_targets(checker.hir, f) {
        let saved_prov = std::mem::replace(&mut ctx.provided_caps, provided);
        ctx.invoke_callable(BoundCallable::Named(drop_fn), &[], f.span, &mut row);
        ctx.provided_caps = saved_prov;
    }
    row
}

fn emit_execution_class_diags(f: &HirFn, row: &EffectRow, diags: &mut Vec<Diagnostic>) {
    if f.attrs.is_real_time {
        if let Some((reason, chain, span)) = &row.suspend_witness {
            let chain_text = chain.join(" -> ");
            let (code, kind) = match row.suspend {
                ExecutionClass::RealTimeSafe => ("", ""),
                ExecutionClass::MayPark => ("E_PARK_IN_REAL_TIME", "may-park operation"),
                ExecutionClass::WorkerBlocking => {
                    ("E_BLOCKING_IN_REAL_TIME", "worker-blocking operation")
                }
                ExecutionClass::Unknown => ("E_INDIRECT_IN_REAL_TIME", "unverified call"),
            };
            if !code.is_empty() {
                diags.push(
                    Diagnostic::error(format!(
                        "`@real_time` function `{}` reaches {kind} `{reason}` via call chain: {chain_text}",
                        f.name
                    ))
                    .with_code(code)
                    .with_primary(*span, format!("{kind} `{reason}` forbidden in `@real_time`"))
                    .with_help(format!("full call chain: {chain_text}")),
                );
            }
        }
        if row.alloc != AllocClass::NoAlloc {
            if let Some((reason, chain, span)) = &row.alloc_witness {
                let chain_text = chain.join(" -> ");
                diags.push(
                    Diagnostic::error(format!(
                        "`@real_time` function `{}` reaches allocation `{reason}` via call chain: {chain_text}",
                        f.name
                    ))
                    .with_code("E_ALLOC_IN_REAL_TIME")
                    .with_primary(*span, format!("allocation `{reason}` forbidden in `@real_time`"))
                    .with_help(format!("full call chain: {chain_text}")),
                );
            }
        }
    } else if f.attrs.is_may_park {
        let (code, kind) = match row.suspend {
            ExecutionClass::RealTimeSafe | ExecutionClass::MayPark => return,
            ExecutionClass::WorkerBlocking => {
                ("E_BLOCKING_IN_MAY_PARK", "worker-blocking operation")
            }
            ExecutionClass::Unknown => (
                "E_INDIRECT_IN_MAY_PARK",
                "unverified call that may block",
            ),
        };
        if let Some((reason, chain, span)) = &row.suspend_witness {
            let chain_text = chain.join(" -> ");
            diags.push(
                Diagnostic::error(format!(
                    "`@may_park` function `{}` reaches {kind} `{reason}` via call chain: {chain_text}",
                    f.name
                ))
                .with_code(code)
                .with_primary(*span, format!("{kind} `{reason}` forbidden in `@may_park`"))
                .with_help(format!("full call chain: {chain_text}")),
            );
        }
    }
}

fn check_call_callback_bounds(
    checker: &Checker<'_>,
    _f: &HirFn,
    body: &HirBlock,
    diags: &mut Vec<Diagnostic>,
) {
    let mut env = CallableEnv::new();
    check_call_callback_bounds_block(checker, body, &mut env, diags);
}

fn check_call_callback_bounds_block<'h>(
    checker: &Checker<'h>,
    block: &'h HirBlock,
    env: &mut CallableEnv<'h>,
    diags: &mut Vec<Diagnostic>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                check_call_callback_bounds_expr(checker, init, env, diags);
                record_callable_binding(env, pattern, init);
                if let Some(eb) = else_branch {
                    check_call_callback_bounds_block(checker, eb, env, diags);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                check_call_callback_bounds_expr(checker, target, env, diags);
                check_call_callback_bounds_expr(checker, value, env, diags);
                if let HirExprKind::Path {
                    res: Resolution::Local(lid),
                    ..
                } = &target.kind
                {
                    env.entry(*lid).or_default().push(value);
                }
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => {
                check_call_callback_bounds_expr(checker, expr, env, diags);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        check_call_callback_bounds_expr(checker, tail, env, diags);
    }
}

fn check_call_callback_bounds_expr<'h>(
    checker: &Checker<'h>,
    expr: &'h HirExpr,
    env: &mut CallableEnv<'h>,
    diags: &mut Vec<Diagnostic>,
) {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            let mut visited_locals = HashSet::new();
            let def_targets = resolve_def_callees(callee, env, &mut visited_locals);
            for did in def_targets {
                if let Some(callee_fn) = checker.hir.fns.get(&did) {
                    if callee_fn.vis.is_pub() || callee_fn.attrs.export.is_some() {
                        let eff_params = effect_param_names(callee_fn);
                        for (idx, p) in callee_fn.params.iter().enumerate() {
                            let Some(pty) = &p.ty else { continue };
                            let Some(arg) = args.get(idx) else { continue };
                            check_param_callback_bounds(
                                checker,
                                pty,
                                &arg.value,
                                arg.span,
                                &eff_params,
                                &callee_fn.name,
                                &p.name,
                                env,
                                diags,
                            );
                        }
                    }
                }
            }
            check_call_callback_bounds_expr(checker, callee, env, diags);
            for a in args {
                check_call_callback_bounds_expr(checker, &a.value, env, diags);
            }
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                if let Some((_, val)) = parse_cap_binding(p) {
                    check_call_callback_bounds_expr(checker, val, env, diags);
                } else {
                    check_call_callback_bounds_expr(checker, p, env, diags);
                }
            }
            check_call_callback_bounds_block(checker, body, env, diags);
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            check_call_callback_bounds_block(checker, b, env, diags);
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            check_call_callback_bounds_expr(checker, cond, env, diags);
            check_call_callback_bounds_block(checker, then_branch, env, diags);
            if let Some(eb) = else_branch {
                check_call_callback_bounds_expr(checker, eb, env, diags);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            check_call_callback_bounds_expr(checker, cond, env, diags);
            check_call_callback_bounds_block(checker, body, env, diags);
        }
        HirExprKind::For { iter, body, .. } => {
            check_call_callback_bounds_expr(checker, iter, env, diags);
            check_call_callback_bounds_block(checker, body, env, diags);
        }
        HirExprKind::Match { scrutinee, arms } => {
            check_call_callback_bounds_expr(checker, scrutinee, env, diags);
            for a in arms {
                if let Some(g) = &a.guard {
                    check_call_callback_bounds_expr(checker, g, env, diags);
                }
                check_call_callback_bounds_expr(checker, &a.body, env, diags);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            check_call_callback_bounds_expr(checker, base, env, diags);
            for a in args {
                check_call_callback_bounds_expr(checker, &a.value, env, diags);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            check_call_callback_bounds_expr(checker, lhs, env, diags);
            check_call_callback_bounds_expr(checker, rhs, env, diags);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => {
            check_call_callback_bounds_expr(checker, e, env, diags);
        }
        HirExprKind::ComptimeFor { body, .. } => {
            check_call_callback_bounds_block(checker, body, env, diags);
        }
        HirExprKind::When { cond, then_branch, else_branch, .. } => {
            let (take_then, take_else) = super::reachable_when_arms(checker.hir, expr.span, cond);
            if take_then {
                check_call_callback_bounds_block(checker, then_branch, env, diags);
            }
            if take_else {
                if let Some(other) = else_branch {
                    check_call_callback_bounds_expr(checker, other, env, diags);
                }
            }
        }
        _ => {}
    }
}

fn push_callback_cap_diag(
    checker: &Checker<'_>,
    arg_expr: &HirExpr,
    arg_span: Span,
    cap: &str,
    callee_name: &str,
    param_name: &str,
    diags: &mut Vec<Diagnostic>,
) {
    // Type checking already rejects named/typed callback capability mismatches with E0301
    // at this exact span; only emit E0315 when E0301 did not carry `cap` (e.g. closures,
    // whose inferred `Ty::Fn::needs` inherits the expected parameter's row).
    let ty_reports_cap = checker.expr_types.get(&arg_expr.id).is_some_and(|ty| {
        matches!(
            checker.tctx.resolve(ty),
            Ty::Fn { needs, .. } | Ty::Closure { needs, .. } if needs.iter().any(|n| n == cap)
        )
    });
    let already_reported = ty_reports_cap
        && checker.diagnostics.as_slice().iter().any(|d| {
            d.is_error()
                && d.code.is_some_and(|c| c.as_str() == "E0301")
                && d.primary_span().is_some_and(|s| s == arg_span)
        });
    if already_reported {
        return;
    }
    diags.push(
        Diagnostic::error(format!(
            "callback requires capability `{cap}`, which is not allowed by `{callee_name}` parameter `{param_name}`"
        ))
        .with_code("E0315")
        .with_primary(arg_span, format!("callback requires `{cap}`"))
        .with_help(format!(
            "add `uses {{ {cap} }}` to parameter `{param_name}` or pass a pure callback"
        )),
    );
}

#[allow(clippy::too_many_arguments)]
fn check_param_callback_bounds(
    checker: &Checker<'_>,
    pty: &slime_hir::HirType,
    arg_expr: &HirExpr,
    arg_span: Span,
    eff_params: &BTreeSet<String>,
    callee_name: &str,
    param_name: &str,
    env: &CallableEnv<'_>,
    diags: &mut Vec<Diagnostic>,
) {
    match &pty.kind {
        HirTypeKind::Fn { needs, .. } => {
            if needs.iter().any(|n| eff_params.contains(n)) {
                return;
            }
            let actual = super::providers::expr_callable_caps_with_env(checker, arg_expr, env);
            for cap in actual {
                if !needs.iter().any(|n| n == &cap) {
                    push_callback_cap_diag(
                        checker,
                        arg_expr,
                        arg_span,
                        &cap,
                        callee_name,
                        param_name,
                        diags,
                    );
                }
            }
        }
        HirTypeKind::Tuple(ts) => {
            if let HirExprKind::Tuple(elems) = &arg_expr.kind {
                for (t, e) in ts.iter().zip(elems.iter()) {
                    check_param_callback_bounds(
                        checker,
                        t,
                        e,
                        e.span,
                        eff_params,
                        callee_name,
                        param_name,
                        env,
                        diags,
                    );
                }
            } else {
                for t in ts {
                    if let Some(fixed) = fn_param_fixed_needs(t, eff_params) {
                        let actual =
                            super::providers::expr_callable_caps_with_env(checker, arg_expr, env);
                        for cap in actual {
                            if !fixed.iter().any(|n| n == &cap) {
                                push_callback_cap_diag(
                                    checker,
                                    arg_expr,
                                    arg_span,
                                    &cap,
                                    callee_name,
                                    param_name,
                                    diags,
                                );
                            }
                        }
                        break;
                    }
                }
            }
        }
        HirTypeKind::Named { args, .. } => {
            for a in args {
                if let Some(fixed) = fn_param_fixed_needs(a, eff_params) {
                    let actual =
                        super::providers::expr_callable_caps_with_env(checker, arg_expr, env);
                    for cap in actual {
                        if !fixed.iter().any(|n| n == &cap) {
                            push_callback_cap_diag(
                                checker,
                                arg_expr,
                                arg_span,
                                &cap,
                                callee_name,
                                param_name,
                                diags,
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn fn_param_fixed_needs<'a>(
    pty: &'a slime_hir::HirType,
    eff_params: &BTreeSet<String>,
) -> Option<&'a [String]> {
    match &pty.kind {
        HirTypeKind::Fn { needs, .. } => {
            if needs.iter().any(|n| eff_params.contains(n)) {
                None
            } else {
                Some(needs.as_slice())
            }
        }
        HirTypeKind::Named { args, .. } | HirTypeKind::Tuple(args) => args
            .iter()
            .find_map(|a| fn_param_fixed_needs(a, eff_params)),
        _ => None,
    }
}

fn resolve_def_callees(
    expr: &HirExpr,
    env: &CallableEnv<'_>,
    visited: &mut HashSet<LocalId>,
) -> Vec<DefId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } => vec![*did],
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => {
            if !visited.insert(*lid) {
                return Vec::new();
            }
            let Some(exprs) = env.get(lid) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for e in exprs {
                out.extend(resolve_def_callees(e, env, visited));
            }
            out
        }
        HirExprKind::TypeApply { expr: inner, .. } => resolve_def_callees(inner, env, visited),
        HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => b
            .tail
            .as_deref()
            .map_or_else(Vec::new, |t| resolve_def_callees(t, env, visited)),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            let mut out = then_branch
                .tail
                .as_deref()
                .map_or_else(Vec::new, |t| resolve_def_callees(t, env, visited));
            if let Some(eb) = else_branch {
                out.extend(resolve_def_callees(eb, env, visited));
            }
            out
        }
        HirExprKind::Match { arms, .. } => {
            let mut out = Vec::new();
            for arm in arms {
                out.extend(resolve_def_callees(&arm.body, env, visited));
            }
            out
        }
        _ => Vec::new(),
    }
}

impl<'h> WalkCtx<'_, 'h> {
    fn resolve_callables(&self, expr: &'h HirExpr) -> Vec<BoundCallable<'h>> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } => vec![BoundCallable::Named(*did)],
            HirExprKind::Path {
                res: Resolution::Local(lid),
                ..
            } => self.env.get(lid).cloned().unwrap_or_default(),
            HirExprKind::Closure { .. } => {
                vec![BoundCallable::Closure(expr, self.env.clone())]
            }
            HirExprKind::TypeApply { expr: inner, .. } => self.resolve_callables(inner),
            HirExprKind::Block(b) | HirExprKind::Provide { body: b, .. } => b
                .tail
                .as_deref()
                .map_or_else(Vec::new, |t| self.resolve_callables(t)),
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                let mut out = then_branch
                    .tail
                    .as_deref()
                    .map_or_else(Vec::new, |t| self.resolve_callables(t));
                if let Some(eb) = else_branch {
                    out.extend(self.resolve_callables(eb));
                }
                out
            }
            HirExprKind::Match { arms, .. } => {
                let mut out = Vec::new();
                for arm in arms {
                    out.extend(self.resolve_callables(&arm.body));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    fn bind_local(&mut self, local: LocalId, expr: &'h HirExpr, replace: bool) {
        let targets = self.resolve_callables(expr);
        if targets.is_empty() {
            if replace {
                self.env.remove(&local);
            } else if matches!(
                self.checker.expr_types.get(&expr.id).map(|t| self.checker.tctx.resolve(t)),
                Some(Ty::Fn { .. } | Ty::Closure { .. })
            ) {
                self.env.entry(local).or_default().push(BoundCallable::Unknown);
            }
            return;
        }
        if replace {
            self.env.insert(local, targets);
        } else {
            self.env.entry(local).or_default().extend(targets);
        }
    }

    fn block(&mut self, block: &'h HirBlock, row: &mut EffectRow) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    pattern,
                    init,
                    else_branch,
                    ..
                } => {
                    self.expr(init, row);
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        self.bind_local(*local, init, true);
                    }
                    if let Some(eb) = else_branch {
                        self.block(eb, row);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.expr(target, row);
                    self.expr(value, row);
                    if let HirExprKind::Path {
                        res: Resolution::Local(lid),
                        ..
                    } = &target.kind
                    {
                        self.bind_local(*lid, value, false);
                    }
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.expr(expr, row),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, row);
        }
    }

    fn invoke_callable(
        &mut self,
        target: BoundCallable<'h>,
        args: &'h [HirCallArg],
        span: Span,
        row: &mut EffectRow,
    ) {
        match target {
            BoundCallable::Named(did) => {
                let Some(callee) = self.checker.hir.fns.get(&did) else {
                    row.note_suspend(ExecutionClass::Unknown, "UnknownCall", self.chain.clone(), span);
                    return;
                };
                if callee.body.is_none() {
                    if self
                        .checker
                        .hir
                        .def(did)
                        .is_some_and(|d| d.kind == slime_hir::DefKind::ExternFn)
                    {
                        let mut c = self.chain.clone();
                        c.push(callee.name.clone());
                        row.note_suspend(ExecutionClass::WorkerBlocking, "ForeignCall", c.clone(), span);
                        row.note_alloc(AllocClass::Unknown, "ForeignCall", c, span);
                    }
                    return;
                }
                if callee.attrs.is_worker_blocking {
                    let mut c = self.chain.clone();
                    c.push(callee.name.clone());
                    row.note_suspend(ExecutionClass::WorkerBlocking, &callee.name, c, span);
                }
                if !self.active_fns.insert(did) {
                    return;
                }
                let mut child_env = HashMap::new();
                for (idx, p) in callee.params.iter().enumerate() {
                    if let Some(arg) = args.get(idx) {
                        let resolved = self.resolve_callables(&arg.value);
                        if !resolved.is_empty() {
                            child_env.insert(p.local, resolved);
                        }
                    }
                }
                let saved_env = std::mem::replace(&mut self.env, child_env);
                self.chain.push(callee.name.clone());
                let mut sub = EffectRow::default();
                if let Some(body) = &callee.body {
                    self.block(body, &mut sub);
                }
                self.chain.pop();
                self.env = saved_env;
                self.active_fns.remove(&did);
                for (cap, (wchain, wspan)) in &sub.cap_witness {
                    if !self.provided_caps.contains(cap) {
                        row.note_cap(cap.clone(), wchain.clone(), *wspan);
                    }
                }
                if let Some((reason, wchain, wspan)) = &sub.alloc_witness {
                    row.note_alloc(sub.alloc, reason, wchain.clone(), *wspan);
                }
                if let Some((reason, wchain, wspan)) = &sub.suspend_witness {
                    row.note_suspend(sub.suspend, reason, wchain.clone(), *wspan);
                }
            }
            BoundCallable::Closure(closure_expr, captured_env) => {
                if !self.active_closures.insert(closure_expr.id) {
                    return;
                }
                if let HirExprKind::Closure { body, .. } = &closure_expr.kind {
                    let saved_env = std::mem::replace(&mut self.env, captured_env);
                    self.chain.push("<closure>".to_owned());
                    self.expr(body, row);
                    self.chain.pop();
                    self.env = saved_env;
                }
                self.active_closures.remove(&closure_expr.id);
            }
            BoundCallable::Unknown => {
                row.note_suspend(ExecutionClass::Unknown, "IndirectCall", self.chain.clone(), span);
                row.note_alloc(AllocClass::Unknown, "IndirectCall", self.chain.clone(), span);
            }
        }
    }

    fn expr(&mut self, expr: &'h HirExpr, row: &mut EffectRow) {
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                for a in args {
                    if !matches!(a.value.kind, HirExprKind::Closure { .. }) {
                        self.expr(&a.value, row);
                    }
                }
                if let HirExprKind::Path {
                    res: Resolution::Builtin(sym),
                    ..
                } = &callee.kind
                {
                    match sym {
                        BuiltinSym::FnPrint | BuiltinSym::FnPrintln | BuiltinSym::FnDbg => {
                            if !self.provided_caps.contains("Console") {
                                row.note_cap("Console".to_owned(), self.chain.clone(), expr.span);
                            }
                            row.note_alloc(AllocClass::MayAlloc, "print", self.chain.clone(), expr.span);
                            row.note_suspend(
                                ExecutionClass::WorkerBlocking,
                                "print",
                                self.chain.clone(),
                                expr.span,
                            );
                        }
                        BuiltinSym::FnTasks | BuiltinSym::FnRace | BuiltinSym::FnSelect | BuiltinSym::FnSpawn | BuiltinSym::FnParFor => {
                            row.note_suspend(
                                ExecutionClass::MayPark,
                                "tasks",
                                self.chain.clone(),
                                expr.span,
                            );
                            for a in args {
                                if matches!(a.value.kind, HirExprKind::Closure { .. }) {
                                    self.invoke_callable(
                                        BoundCallable::Closure(&a.value, self.env.clone()),
                                        &[],
                                        a.span,
                                        row,
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                let targets = self.resolve_callables(callee);
                if !targets.is_empty() {
                    for target in targets {
                        self.invoke_callable(target, args, expr.span, row);
                    }
                } else {
                    self.expr(callee, row);
                    row.note_suspend(
                        ExecutionClass::Unknown,
                        "IndirectCall",
                        self.chain.clone(),
                        expr.span,
                    );
                    row.note_alloc(AllocClass::Unknown, "IndirectCall", self.chain.clone(), expr.span);
                }
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } => {
                for a in args {
                    if !matches!(a.value.kind, HirExprKind::Closure { .. }) {
                        self.expr(&a.value, row);
                    }
                }
                if let HirExprKind::Path {
                    res: Resolution::Builtin(sym),
                    ..
                } = &base.kind
                {
                    if let Some(cap) = sym.capability_name() {
                        let is_ctor = super::builtin_cap_spec(cap)
                            .is_some_and(|spec| spec.provider_ctors.contains(&method.as_str()));
                        if !is_ctor
                            && !(cap == "Clock" && method == "delta_secs" && self.fixed_clock)
                        {
                            if !self.provided_caps.contains(cap) {
                                row.note_cap(cap.to_owned(), self.chain.clone(), expr.span);
                            }
                            let (class, reason) = classify_cap_op(cap, method);
                            if class != ExecutionClass::RealTimeSafe {
                                row.note_suspend(class, reason, self.chain.clone(), expr.span);
                            }
                        }
                        return;
                    }
                }
                self.expr(base, row);
                if let Some(bty) = self.checker.expr_types.get(&base.id) {
                    let resolved = self.checker.tctx.resolve(bty);
                    if let Ty::Capability(cap) = &resolved {
                        if !self.provided_caps.contains(cap) {
                            row.note_cap(cap.clone(), self.chain.clone(), expr.span);
                        }
                        let (class, reason) = classify_cap_op(cap, method);
                        if class != ExecutionClass::RealTimeSafe {
                            row.note_suspend(class, reason, self.chain.clone(), expr.span);
                        }
                        return;
                    }
                    if let Ty::Chan(_) = resolved {
                        match method.as_str() {
                            "recv" | "send" | "recv_wait" | "send_wait" | "recv_owned" => {
                                row.note_suspend(
                                    ExecutionClass::MayPark,
                                    &format!("Chan.{method}"),
                                    self.chain.clone(),
                                    expr.span,
                                );
                            }
                            _ => {}
                        }
                    } else if let Ty::Lock(_) | Ty::OnceLock(_) = resolved {
                        let is_once = matches!(resolved, Ty::OnceLock(_));
                        if (!is_once && matches!(method.as_str(), "with" | "lock" | "acquire" | "set"))
                            || (is_once && matches!(method.as_str(), "get_or_init" | "set"))
                        {
                            row.note_suspend(
                                ExecutionClass::WorkerBlocking,
                                &format!("{}.{method}", if is_once { "OnceLock" } else { "Lock" }),
                                self.chain.clone(),
                                expr.span,
                            );
                        }
                        for a in args {
                            if matches!(a.value.kind, HirExprKind::Closure { .. }) {
                                self.invoke_callable(
                                    BoundCallable::Closure(&a.value, self.env.clone()),
                                    &[],
                                    a.span,
                                    row,
                                );
                            }
                        }
                    }
                }
                let is_container_from = method == "from"
                    && matches!(
                        &base.kind,
                        HirExprKind::Path { segments, .. }
                            if segments.first().is_some_and(|s| matches!(
                                s.as_str(),
                                "String" | "Vec" | "Map" | "HashMap" | "BTreeMap" | "Set"
                            ))
                    );
                if is_container_from
                    || matches!(
                        method.as_str(),
                        "push"
                            | "push_str"
                            | "insert"
                            | "reserve"
                            | "clone"
                            | "to_string"
                            | "collect"
                            | "new"
                            | "with_capacity"
                            | "bounded"
                            | "rendezvous"
                            | "extend"
                            | "append"
                            | "format"
                            | "into_bytes"
                            | "concat"
                    )
                {
                    row.note_alloc(AllocClass::MayAlloc, method, self.chain.clone(), expr.span);
                }
                if let Some(bty) = self.checker.expr_types.get(&base.id) {
                    let resolved = self.checker.tctx.resolve(bty);
                    if let Ty::Named(did, _) = resolved {
                        if let Some(mid) = self
                            .checker
                            .hir
                            .inherent_methods
                            .get(&(did, method.to_owned()))
                            .copied()
                            .or_else(|| {
                                self.checker
                                    .hir
                                    .trait_impl_methods
                                    .get(&(did, method.to_owned()))
                                    .map(|&(_, m)| m)
                            })
                        {
                            self.invoke_callable(BoundCallable::Named(mid), args, expr.span, row);
                        }
                    }
                }
            }
            HirExprKind::Provide { providers, body } => {
                let saved_caps = self.provided_caps.clone();
                let saved_clock = self.fixed_clock;
                let mut next_caps = saved_caps.clone();
                let mut next_clock = saved_clock;
                // Evaluate every provider expression against the outer scope before exposing new caps.
                for p in providers {
                    if let Some((cap, val)) = parse_cap_binding(p) {
                        self.expr(val, row);
                        next_caps.insert(cap.to_owned());
                    } else {
                        self.expr(p, row);
                        if let Some(cap) = super::extract_provider_cap(p) {
                            if cap == "Clock"
                                && matches!(&p.kind, HirExprKind::MethodCall { method, .. } if method == "Fixed")
                            {
                                next_clock = true;
                            }
                            next_caps.insert(cap);
                        }
                    }
                }
                self.provided_caps = next_caps;
                self.fixed_clock = next_clock;
                self.block(body, row);
                self.provided_caps = saved_caps;
                self.fixed_clock = saved_clock;
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.block(b, row),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, row);
                self.block(then_branch, row);
                if let Some(eb) = else_branch {
                    self.expr(eb, row);
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.expr(cond, row);
                self.block(body, row);
            }
            HirExprKind::For { iter, body, .. } => {
                self.expr(iter, row);
                self.block(body, row);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee, row);
                for a in arms {
                    if let Some(g) = &a.guard {
                        self.expr(g, row);
                    }
                    self.expr(&a.body, row);
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                self.expr(lhs, row);
                self.expr(rhs, row);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::FieldProject { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => self.expr(e, row),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.expr(e, row);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.expr(e, row);
                }
                if let Some(r) = rest {
                    self.expr(r, row);
                }
            }
            HirExprKind::ArrayRepeat { value, count, .. } => {
                self.expr(value, row);
                self.expr(count, row);
            }
            HirExprKind::MapLit(entries) => {
                for (k, v) in entries {
                    self.expr(k, row);
                    self.expr(v, row);
                }
            }
            HirExprKind::FormatString { parts } => {
                row.note_alloc(AllocClass::MayAlloc, "format", self.chain.clone(), expr.span);
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.expr(inner, row);
                    }
                }
            }
            HirExprKind::ComptimeFor { body, .. } => self.block(body, row),
            HirExprKind::When { cond, then_branch, else_branch, .. } => {
                let (take_then, take_else) = super::reachable_when_arms(self.checker.hir, expr.span, cond);
                if take_then {
                    self.block(then_branch, row);
                }
                if take_else {
                    if let Some(other) = else_branch {
                        self.expr(other, row);
                    }
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.expr(cond, row);
                if let Some(m) = message {
                    self.expr(m, row);
                }
            }
            HirExprKind::Closure { .. } => {}
            _ => {}
        }
    }
}

fn classify_cap_op(cap: &str, method: &str) -> (ExecutionClass, &'static str) {
    match (cap, method) {
        ("Net", "wait") => (ExecutionClass::MayPark, "Net.wait"),
        ("Clock", "sleep_until_ns") => (ExecutionClass::MayPark, "Clock.sleep_until_ns"),
        ("Fs", _) => (ExecutionClass::WorkerBlocking, "Fs"),
        ("Db", _) => (ExecutionClass::WorkerBlocking, "Db"),
        ("Stdio", _) => (ExecutionClass::WorkerBlocking, "Stdio"),
        ("Process", _) => (ExecutionClass::WorkerBlocking, "Process"),
        ("Net", op) if op.starts_with("h3_") => (ExecutionClass::WorkerBlocking, "NetBlocking"),
        ("Http", _) => (ExecutionClass::WorkerBlocking, "Http"),
        ("Tls", _) => (ExecutionClass::WorkerBlocking, "Tls"),
        ("Desktop", _) => (ExecutionClass::WorkerBlocking, "Desktop"),
        ("Console", _) => (ExecutionClass::WorkerBlocking, "Console"),
        (
            "Net",
            "tcp_listen"
            | "tcp_listen_addr"
            | "tcp_connect"
            | "tcp_connect_host"
            | "tcp_connect_host_phased"
            | "tcplistener_accept"
            | "tcpstream_read_into"
            | "tcpstream_write",
        ) => (ExecutionClass::WorkerBlocking, "NetBlocking"),
        (
            "Clock",
            "delta_secs" | "now_ns" | "unix_ms" | "deadline_after_ns" | "is_expired"
            | "poll_ready_timers",
        ) => (ExecutionClass::RealTimeSafe, "Clock"),
        _ => (ExecutionClass::Unknown, "ProviderCall"),
    }
}
