//! L06 composable resource-effect, allocation, and suspension analysis.
//!
//! Propagates capability rows, allocation, and `RealTimeSafe` / `MayPark` /
//! `WorkerBlocking` / `Unknown` requirements context-sensitively through
//! closures, local callback aliases, and higher-order call chains with full
//! chain witnesses. Also enforces `Console` in `Edition::V05` with default
//! grants on `main` and `test`.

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
use super::providers::effect_param_names;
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
    Closure(&'h HirExpr),
}

struct WalkCtx<'c, 'h> {
    checker: &'c Checker<'h>,
    env: HashMap<LocalId, BoundCallable<'h>>,
    provided_caps: BTreeSet<String>,
    fixed_clock: bool,
    chain: Vec<String>,
    active_fns: HashSet<DefId>,
    active_closures: HashSet<slime_hir::HirId>,
}

/// Scans an expression's direct and transitively invoked effect row.
pub(crate) fn scan_expr_effects(checker: &Checker<'_>, expr: &HirExpr) -> EffectRow {
    let mut ctx = WalkCtx {
        checker,
        env: HashMap::new(),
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
/// 2. Pure exported callback bounds (`pub fn hof(cb: fn() -> T)` rejects effectful callbacks).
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

        // Pure exported callback bounds & effect-param completeness.
        check_call_callback_bounds(checker, f, body, &mut diags);

        // Edition 0.5: `Console` is a named effect granted by default to `main` and `test`.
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
                if f.needs.is_empty() {
                    let insert_at = Span::new(body.span.file, body.span.start, body.span.start);
                    diag = diag.with_suggestion(Suggestion {
                        span: insert_at,
                        replacement: "uses { Console } ".to_owned(),
                        message: "insert `uses { Console }`".to_owned(),
                        applicability: Applicability::MachineApplicable,
                    });
                }
                diags.push(diag);
            }
        }
    }

    for t in &checker.hir.tests {
        check_call_callback_bounds_block(checker, &t.body, &t.needs, true, &mut diags);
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
        if row.alloc != AllocClass::NoAlloc && row.suspend == ExecutionClass::RealTimeSafe {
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
    } else if f.attrs.is_may_park && row.suspend == ExecutionClass::WorkerBlocking {
        if let Some((reason, chain, span)) = &row.suspend_witness {
            let chain_text = chain.join(" -> ");
            diags.push(
                Diagnostic::error(format!(
                    "`@may_park` function `{}` reaches worker-blocking operation `{reason}` via call chain: {chain_text}",
                    f.name
                ))
                .with_code("E_BLOCKING_IN_MAY_PARK")
                .with_primary(*span, format!("worker-blocking `{reason}` forbidden in `@may_park`"))
                .with_help(format!("full call chain: {chain_text}")),
            );
        }
    }
}

fn check_call_callback_bounds(
    checker: &Checker<'_>,
    f: &HirFn,
    body: &HirBlock,
    diags: &mut Vec<Diagnostic>,
) {
    let mut allowed = f.needs.clone();
    if !f.vis.is_pub() && f.attrs.export.is_none() {
        if let Some(inf) = checker.inferred_caps.get(&f.def_id) {
            allowed.extend(inf.iter().cloned());
        }
    }
    check_call_callback_bounds_block(checker, body, &allowed, false, diags);
}

fn check_call_callback_bounds_block(
    checker: &Checker<'_>,
    block: &HirBlock,
    allowed_caps: &[String],
    is_test: bool,
    diags: &mut Vec<Diagnostic>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                init, else_branch, ..
            } => {
                check_call_callback_bounds_expr(checker, init, allowed_caps, is_test, diags);
                if let Some(eb) = else_branch {
                    check_call_callback_bounds_block(checker, eb, allowed_caps, is_test, diags);
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                check_call_callback_bounds_expr(checker, target, allowed_caps, is_test, diags);
                check_call_callback_bounds_expr(checker, value, allowed_caps, is_test, diags);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => {
                check_call_callback_bounds_expr(checker, expr, allowed_caps, is_test, diags);
            }
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        check_call_callback_bounds_expr(checker, tail, allowed_caps, is_test, diags);
    }
}

fn check_call_callback_bounds_expr(
    checker: &Checker<'_>,
    expr: &HirExpr,
    allowed_caps: &[String],
    is_test: bool,
    diags: &mut Vec<Diagnostic>,
) {
    match &expr.kind {
        HirExprKind::Call { callee, args, .. } => {
            if let Some(did) = unwrap_def_callee(callee) {
                if let Some(callee_fn) = checker.hir.fns.get(&did) {
                    if callee_fn.vis.is_pub() || callee_fn.attrs.export.is_some() {
                        let eff_params = effect_param_names(callee_fn);
                        for (idx, p) in callee_fn.params.iter().enumerate() {
                            let Some(pty) = &p.ty else { continue };
                            let HirTypeKind::Fn { needs, .. } = &pty.kind else {
                                continue;
                            };
                            // Effect-parameterized callbacks propagate to the caller instead of
                            // requiring a fixed bound here.
                            if needs.iter().any(|n| eff_params.contains(n)) {
                                continue;
                            }
                            let Some(arg) = args.get(idx) else { continue };
                            let actual = super::providers::expr_callable_caps(checker, &arg.value);
                            for cap in actual {
                                if !needs.iter().any(|n| n == &cap) {
                                    diags.push(
                                        Diagnostic::error(format!(
                                            "callback requires capability `{cap}`, which is not allowed by `{}` parameter `{}`",
                                            callee_fn.name, p.name
                                        ))
                                        .with_code("E0315")
                                        .with_primary(
                                            arg.span,
                                            format!("callback requires `{cap}`"),
                                        )
                                        .with_help(format!(
                                            "add `uses {{ {cap} }}` to parameter `{}` or pass a pure callback",
                                            p.name
                                        )),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            check_call_callback_bounds_expr(checker, callee, allowed_caps, is_test, diags);
            for a in args {
                check_call_callback_bounds_expr(checker, &a.value, allowed_caps, is_test, diags);
            }
        }
        HirExprKind::Provide { providers, body } => {
            let mut next_allowed = allowed_caps.to_vec();
            for p in providers {
                if let Some((cap, val)) = parse_cap_binding(p) {
                    check_call_callback_bounds_expr(checker, val, &next_allowed, is_test, diags);
                    next_allowed.push(cap.to_owned());
                } else {
                    check_call_callback_bounds_expr(checker, p, &next_allowed, is_test, diags);
                    if let Some(cap) = super::extract_provider_cap(p) {
                        next_allowed.push(cap);
                    }
                }
            }
            check_call_callback_bounds_block(checker, body, &next_allowed, is_test, diags);
        }
        HirExprKind::Block(b) | HirExprKind::Loop(b) => {
            check_call_callback_bounds_block(checker, b, allowed_caps, is_test, diags);
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            check_call_callback_bounds_expr(checker, cond, allowed_caps, is_test, diags);
            check_call_callback_bounds_block(checker, then_branch, allowed_caps, is_test, diags);
            if let Some(eb) = else_branch {
                check_call_callback_bounds_expr(checker, eb, allowed_caps, is_test, diags);
            }
        }
        HirExprKind::While { cond, body } => {
            check_call_callback_bounds_expr(checker, cond, allowed_caps, is_test, diags);
            check_call_callback_bounds_block(checker, body, allowed_caps, is_test, diags);
        }
        HirExprKind::For { iter, body, .. } => {
            check_call_callback_bounds_expr(checker, iter, allowed_caps, is_test, diags);
            check_call_callback_bounds_block(checker, body, allowed_caps, is_test, diags);
        }
        HirExprKind::Match { scrutinee, arms } => {
            check_call_callback_bounds_expr(checker, scrutinee, allowed_caps, is_test, diags);
            for a in arms {
                if let Some(g) = &a.guard {
                    check_call_callback_bounds_expr(checker, g, allowed_caps, is_test, diags);
                }
                check_call_callback_bounds_expr(checker, &a.body, allowed_caps, is_test, diags);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            check_call_callback_bounds_expr(checker, base, allowed_caps, is_test, diags);
            for a in args {
                check_call_callback_bounds_expr(checker, &a.value, allowed_caps, is_test, diags);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            check_call_callback_bounds_expr(checker, lhs, allowed_caps, is_test, diags);
            check_call_callback_bounds_expr(checker, rhs, allowed_caps, is_test, diags);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. }
        | HirExprKind::Closure { body: e, .. }
        | HirExprKind::Return(Some(e))
        | HirExprKind::Break(Some(e)) => {
            check_call_callback_bounds_expr(checker, e, allowed_caps, is_test, diags);
        }
        _ => {}
    }
}

fn unwrap_def_callee(expr: &HirExpr) -> Option<DefId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Def(did),
            ..
        } => Some(*did),
        HirExprKind::TypeApply { expr: inner, .. } => unwrap_def_callee(inner),
        _ => None,
    }
}

impl<'h> WalkCtx<'_, 'h> {
    fn resolve_callable(&self, expr: &'h HirExpr) -> Option<BoundCallable<'h>> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(did),
                ..
            } => Some(BoundCallable::Named(*did)),
            HirExprKind::Path {
                res: Resolution::Local(lid),
                ..
            } => self.env.get(lid).cloned(),
            HirExprKind::Closure { .. } => Some(BoundCallable::Closure(expr)),
            HirExprKind::TypeApply { expr: inner, .. } => self.resolve_callable(inner),
            _ => None,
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
                        if let Some(bound) = self.resolve_callable(init) {
                            self.env.insert(*local, bound);
                        }
                    }
                    if let Some(eb) = else_branch {
                        self.block(eb, row);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.expr(target, row);
                    self.expr(value, row);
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
                        if let Some(bound) = self.resolve_callable(&arg.value) {
                            child_env.insert(p.local, bound);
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
            BoundCallable::Closure(closure_expr) => {
                if !self.active_closures.insert(closure_expr.id) {
                    return;
                }
                if let HirExprKind::Closure { body, .. } = &closure_expr.kind {
                    self.chain.push("<closure>".to_owned());
                    self.expr(body, row);
                    self.chain.pop();
                }
                self.active_closures.remove(&closure_expr.id);
            }
        }
    }

    fn expr(&mut self, expr: &'h HirExpr, row: &mut EffectRow) {
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                for a in args {
                    // Only evaluate non-closure args eagerly; closure bodies run when invoked.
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
                        BuiltinSym::FnTasks | BuiltinSym::FnSpawn | BuiltinSym::FnParFor => {
                            row.note_suspend(
                                ExecutionClass::MayPark,
                                "tasks",
                                self.chain.clone(),
                                expr.span,
                            );
                            for a in args {
                                if matches!(a.value.kind, HirExprKind::Closure { .. }) {
                                    self.invoke_callable(
                                        BoundCallable::Closure(&a.value),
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
                if let Some(target) = self.resolve_callable(callee) {
                    self.invoke_callable(target, args, expr.span, row);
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
                        if !is_ctor {
                            if !(cap == "Clock" && method == "delta_secs" && self.fixed_clock) {
                                if !self.provided_caps.contains(cap) {
                                    row.note_cap(cap.to_owned(), self.chain.clone(), expr.span);
                                }
                                let (class, reason) = classify_cap_op(cap, method);
                                if class != ExecutionClass::RealTimeSafe {
                                    row.note_suspend(class, reason, self.chain.clone(), expr.span);
                                }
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
                    } else if let Ty::Lock(_) = resolved {
                        if matches!(method.as_str(), "with" | "lock" | "acquire") {
                            row.note_suspend(
                                ExecutionClass::WorkerBlocking,
                                &format!("Lock.{method}"),
                                self.chain.clone(),
                                expr.span,
                            );
                        }
                        for a in args {
                            if matches!(a.value.kind, HirExprKind::Closure { .. }) {
                                self.invoke_callable(
                                    BoundCallable::Closure(&a.value),
                                    &[],
                                    a.span,
                                    row,
                                );
                            }
                        }
                    }
                }
                if matches!(
                    method.as_str(),
                    "push" | "push_str" | "insert" | "reserve" | "clone" | "to_string" | "collect"
                ) {
                    row.note_alloc(AllocClass::MayAlloc, method, self.chain.clone(), expr.span);
                }
                // Check user-defined / inherent / trait method calls if statically known.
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
                for p in providers {
                    if let Some((cap, val)) = parse_cap_binding(p) {
                        self.expr(val, row);
                        self.provided_caps.insert(cap.to_owned());
                    } else {
                        self.expr(p, row);
                        if let Some(cap) = super::extract_provider_cap(p) {
                            if cap == "Clock"
                                && matches!(&p.kind, HirExprKind::MethodCall { method, .. } if method == "Fixed")
                            {
                                self.fixed_clock = true;
                            }
                            self.provided_caps.insert(cap);
                        }
                    }
                }
                self.block(body, row);
                self.provided_caps = saved_caps;
                self.fixed_clock = saved_clock;
            }
            HirExprKind::Block(b) | HirExprKind::Loop(b) => self.block(b, row),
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
            HirExprKind::While { cond, body } => {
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
            | HirExprKind::Break(Some(e)) => self.expr(e, row),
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
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.expr(inner, row);
                    }
                }
            }
            HirExprKind::Assert { cond, message } => {
                self.expr(cond, row);
                if let Some(m) = message {
                    self.expr(m, row);
                }
            }
            // Constructing a closure captures no execution effect until invoked.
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
            | "tcplistener_accept"
            | "tcpstream_read_into"
            | "tcpstream_write",
        ) => (ExecutionClass::WorkerBlocking, "NetBlocking"),
        ("Clock", "delta_secs" | "now_ns" | "unix_ms" | "deadline_after_ns" | "is_expired" | "poll_ready_timers") => {
            (ExecutionClass::RealTimeSafe, "Clock")
        }
        _ => (ExecutionClass::Unknown, "ProviderCall"),
    }
}
