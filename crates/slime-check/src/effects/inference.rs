//! T11 capability inference: private helpers infer transitive `uses { ... }` automatically,
//! while `pub fn` package boundaries require explicit `uses { ... }` with a machine-applicable
//! `slime fix` suggestion.

use std::collections::{BTreeSet, HashMap};

use slime_diagnostics::{Applicability, Diagnostic, Span, Suggestion};
use slime_hir::{
    DefId, HirBlock, HirExpr, HirExprKind, HirFn, HirModule, HirPatternKind, HirStmtKind, HirType,
    HirTypeKind, LocalId, Resolution,
};

/// Computes the transitive capability set inferred for every function in `hir`.
pub(crate) fn infer_private_uses(hir: &HirModule) -> HashMap<DefId, BTreeSet<String>> {
    let mut caps = HashMap::new();
    let mut callers: HashMap<DefId, Vec<_>> = HashMap::new();
    let mut pending = Vec::new();
    for (&did, f) in &hir.fns {
        let scan = Scan::function(hir, f);
        for (callee, provided) in scan.callees {
            callers.entry(callee).or_default().push((did, provided));
        }
        pending.extend(scan.direct.iter().map(|cap| (did, cap.clone())));
        caps.insert(did, scan.direct);
    }
    // Each new requirement travels once per incoming call, including cycles.
    while let Some((callee, cap)) = pending.pop() {
        if let Some(sites) = callers.get(&callee) {
            for (caller, provided) in sites {
                if !provided.contains(&cap)
                    && caps
                        .get_mut(caller)
                        .expect("caller in module")
                        .insert(cap.clone())
                {
                    pending.push((*caller, cap.clone()));
                }
            }
        }
    }
    caps
}

impl crate::checker::CheckResult {
    /// Identify inferred contracts that changed before reusing caller type tables.
    /// Stable bindings without old or new effects need only inspect the edited bodies.
    pub fn changed_capability_contracts(
        &self,
        hir: &HirModule,
        changed: impl IntoIterator<Item = DefId>,
        remap: Option<&HashMap<DefId, DefId>>,
    ) -> Vec<DefId> {
        if remap.is_none()
            && !changed.into_iter().any(|id| {
                let Some(f) = hir.fns.get(&id) else {
                    return false;
                };
                let had_effects = |id: &DefId| {
                    self.inferred_caps
                        .get(id)
                        .is_some_and(|caps| !caps.is_empty())
                };
                if had_effects(&id) {
                    return true;
                }
                let scan = Scan::function(hir, f);
                !scan.direct.is_empty()
                    || scan.callees.iter().any(|(callee, _)| had_effects(callee))
            })
        {
            return Vec::new();
        }
        let current = infer_private_uses(hir);
        self.inferred_caps
            .iter()
            .filter_map(|(&old, caps)| {
                let id = match remap {
                    Some(map) => *map.get(&old)?,
                    None => old,
                };
                current.get(&id).filter(|next| *next != caps).map(|_| id)
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Named(DefId),
    Signature {
        needs: &'a [String],
        ret: &'a HirType,
    },
}

fn signature(ty: &HirType) -> Option<Target<'_>> {
    match &ty.kind {
        HirTypeKind::Fn { needs, ret, .. } => Some(Target::Signature { needs, ret }),
        _ => None,
    }
}

struct Scan<'a> {
    hir: &'a HirModule,
    direct: BTreeSet<String>,
    callees: Vec<(DefId, BTreeSet<String>)>,
    aliases: HashMap<LocalId, Target<'a>>,
}

impl<'a> Scan<'a> {
    fn function(hir: &'a HirModule, f: &'a HirFn) -> Self {
        let eff_params = super::providers::effect_param_names(f);
        let mut scan = Scan {
            hir,
            direct: f
                .needs
                .iter()
                .filter(|cap| !eff_params.contains(*cap))
                .cloned()
                .collect(),
            callees: Vec::new(),
            aliases: HashMap::new(),
        };
        for p in &f.params {
            if let Some(target) = p.ty.as_ref().and_then(signature) {
                scan.aliases.insert(p.local, target);
            }
        }
        if let Some(body) = &f.body {
            scan.block(body, &BTreeSet::new());
        }
        scan.callees.extend(crate::checker::cleanup::collect_hir_drop_callees(hir, f));
        scan
    }

    // A binding carries its signature. Only invoking it consumes capabilities.
    fn target(&self, expr: &'a HirExpr) -> Option<Target<'a>> {
        match &expr.kind {
            HirExprKind::Path {
                res: Resolution::Def(id),
                ..
            } => Some(Target::Named(*id)),
            HirExprKind::Path {
                res: Resolution::Local(id),
                ..
            } => self.aliases.get(id).copied(),
            HirExprKind::TypeApply { expr: inner, .. } => self.target(inner),
            HirExprKind::Block(block) | HirExprKind::Provide { body: block, .. } => {
                self.target(block.tail.as_deref()?)
            }
            // Successful joins have a single function type. Skip diverging arms.
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => then_branch
                .tail
                .as_deref()
                .and_then(|e| self.target(e))
                .or_else(|| self.target(else_branch.as_deref()?)),
            HirExprKind::Match { arms, .. } => arms.iter().find_map(|a| self.target(&a.body)),
            HirExprKind::Call { callee, .. } => match self.target(callee)? {
                Target::Named(id) => signature(self.hir.fns.get(&id)?.ret.as_ref()?),
                Target::Signature { ret, .. } => signature(ret),
            },
            _ => None,
        }
    }

    fn block(&mut self, block: &'a HirBlock, provided: &BTreeSet<String>) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    pattern,
                    ty,
                    init,
                    else_branch,
                    ..
                } => {
                    self.expr(init, provided);
                    if let HirPatternKind::Binding { local, .. } = &pattern.kind {
                        if let Some(target) = ty
                            .as_deref()
                            .and_then(signature)
                            .or_else(|| self.target(init))
                        {
                            self.aliases.insert(*local, target);
                        }
                    }
                    if let Some(eb) = else_branch {
                        self.block(eb, provided);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.expr(target, provided);
                    self.expr(value, provided);
                }
                HirStmtKind::Expr { expr: e, .. }
                | HirStmtKind::Defer { body: e }
                | HirStmtKind::ErrDefer { body: e } => self.expr(e, provided),
                _ => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail, provided);
        }
    }

    fn expr(&mut self, expr: &'a HirExpr, provided: &BTreeSet<String>) {
        match &expr.kind {
            HirExprKind::Call { callee, args, .. } => {
                self.expr(callee, provided);
                match self.target(callee) {
                    Some(Target::Named(id)) => {
                        let callee_fn = self.hir.fns.get(&id);
                        let eff_params = callee_fn
                            .map(super::providers::effect_param_names)
                            .unwrap_or_default();
                        if eff_params.is_empty() {
                            self.callees.push((id, provided.clone()));
                        } else {
                            let mut filtered = provided.clone();
                            filtered.extend(eff_params);
                            self.callees.push((id, filtered));
                        }
                    }
                    Some(Target::Signature { needs, .. }) => {
                        self.direct
                            .extend(needs.iter().filter(|cap| !provided.contains(*cap)).cloned());
                    }
                    None => {
                        if let HirExprKind::Path {
                            res:
                                Resolution::Builtin(
                                    slime_hir::BuiltinSym::FnPrint
                                    | slime_hir::BuiltinSym::FnPrintln
                                    | slime_hir::BuiltinSym::FnDbg,
                                ),
                            ..
                        } = &callee.kind
                        {
                            // Edition 0.4 implicitly grants `Console` for `print`/`println`/`dbg`;
                            // `console_reaching_fns` tracks Console reachability across editions.
                            let eff_edition = self
                                .hir
                                .source_editions
                                .get(&expr.span.file)
                                .copied()
                                .unwrap_or(self.hir.edition);
                            if eff_edition == slime_syntax::Edition::V05
                                && !provided.contains("Console")
                            {
                                self.direct.insert("Console".to_owned());
                            }
                        }
                    }
                }
                for a in args {
                    self.expr(&a.value, provided);
                }
            }
            HirExprKind::MethodCall {
                base, method, args, ..
            } => {
                if let HirExprKind::Path {
                    res: Resolution::Builtin(symbol),
                    ..
                } = &base.kind
                {
                    if let Some(name) = symbol.capability_name() {
                        let constructor = super::builtin_cap_spec(name)
                            .is_some_and(|spec| spec.provider_ctors.contains(&method.as_str()));
                        // Compute shader barriers are checked by stage at `effects/mod.rs:181`,
                        // not dispatched through the host `Gpu` capability.
                        let shader_barrier = name == "Gpu"
                            && matches!(method.as_str(), "workgroup_barrier" | "storage_barrier");
                        if !constructor && !shader_barrier && !provided.contains(name) {
                            self.direct.insert(name.to_owned());
                        }
                    }
                } else if let HirExprKind::Path { segments, .. } = &base.kind {
                    if let Some(name) = segments.first() {
                        if self.hir.capabilities.contains_key(name) && !provided.contains(name) {
                            self.direct.insert(name.clone());
                        } else {
                            self.expr(base, provided);
                        }
                    } else {
                        self.expr(base, provided);
                    }
                } else {
                    self.expr(base, provided);
                }
                for a in args {
                    self.expr(&a.value, provided);
                }
            }
            HirExprKind::Provide { providers, body } => {
                let mut inner_prov = provided.clone();
                for p in providers {
                    if let Some((cap, val)) = parse_cap_binding(p) {
                        self.expr(val, provided);
                        inner_prov.insert(cap.to_owned());
                    } else {
                        self.expr(p, provided);
                        if let Some(cap) = super::extract_provider_cap(p) {
                            inner_prov.insert(cap);
                        }
                    }
                }
                self.block(body, &inner_prov);
            }
            HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => self.block(b, provided),
            HirExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond, provided);
                self.block(then_branch, provided);
                if let Some(eb) = else_branch {
                    self.expr(eb, provided);
                }
            }
            HirExprKind::While { cond, body, .. } => {
                self.expr(cond, provided);
                self.block(body, provided);
            }
            HirExprKind::For { iter, body, .. } => {
                self.expr(iter, provided);
                self.block(body, provided);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee, provided);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.expr(g, provided);
                    }
                    self.expr(&arm.body, provided);
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index {
                base: lhs,
                index: rhs,
            } => {
                self.expr(lhs, provided);
                self.expr(rhs, provided);
            }
            HirExprKind::Unary { expr: e, .. }
            | HirExprKind::Try(e)
            | HirExprKind::Field { base: e, .. }
            | HirExprKind::TypeApply { expr: e, .. }
            | HirExprKind::Closure { body: e, .. }
            | HirExprKind::Return(Some(e))
            | HirExprKind::Break { value: Some(e), .. }
            | HirExprKind::Yield(e) => self.expr(e, provided),
            HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
                for e in es {
                    self.expr(e, provided);
                }
            }
            HirExprKind::StructLit { fields, rest, .. } => {
                for (_, e, _) in fields {
                    self.expr(e, provided);
                }
                if let Some(r) = rest {
                    self.expr(r, provided);
                }
            }
            HirExprKind::FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.expr(inner, provided);
                    }
                }
            }
            HirExprKind::ComptimeFor { body, .. } => self.block(body, provided),
            HirExprKind::When {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                let active = self
                    .hir
                    .file_target_contexts
                    .get(&expr.span.file)
                    .or(self.hir.target_context.as_ref())
                    .map(|ctx| cond.eval(ctx));
                if active != Some(false) {
                    self.block(then_branch, provided);
                }
                if active != Some(true) {
                    if let Some(other) = else_branch {
                        self.expr(other, provided);
                    }
                }
            }
            HirExprKind::FieldProject { base, .. } => self.expr(base, provided),
            HirExprKind::Range { start, end, .. } => {
                if let Some(s) = start {
                    self.expr(s, provided);
                }
                if let Some(e) = end {
                    self.expr(e, provided);
                }
            }
            _ => {}
        }
    }
}

/// Extracts `(cap_name, provider_expr)` from a contextual `with { Cap: expr }` / `Cap: dyn expr` entry.
pub(crate) fn parse_cap_binding(expr: &HirExpr) -> Option<(&str, &HirExpr)> {
    if let HirExprKind::Call { callee, args, .. } = &expr.kind {
        if args.len() == 1 {
            if let Some(lbl) = args[0].label.as_deref() {
                if matches!(lbl, "provide" | "provide_dyn") {
                    if let HirExprKind::Path { segments, .. } = &callee.kind {
                        if let Some(cap) = segments.first() {
                            return Some((cap.as_str(), &args[0].value));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Explain one shortest path using the same calls and scoped providers as
/// inference. Only diagnostics pay for the walk. Visit recursive helpers once.
pub(crate) fn requirement_path(hir: &HirModule, start: DefId, cap: &str) -> Option<String> {
    use std::collections::VecDeque;
    let mut parents = HashMap::from([(start, None)]);
    let mut pending = VecDeque::from([start]);
    while let Some(id) = pending.pop_front() {
        let Some(f) = hir.fns.get(&id) else { continue };
        let scan = Scan::function(hir, f);
        if scan.direct.contains(cap) {
            let mut names = vec![f.name.as_str()];
            let mut at = id;
            while let Some(parent) = parents[&at] {
                names.push(hir.fns[&parent].name.as_str());
                at = parent;
            }
            names.reverse();
            return Some(names.join(" -> "));
        }
        for (next, provided) in scan.callees {
            if !provided.contains(cap) && !parents.contains_key(&next) {
                parents.insert(next, Some(id));
                pending.push_back(next);
            }
        }
    }
    None
}

/// Builds a machine-applicable `E0315` diagnostic suggesting inserting `uses { Cap }` on a `pub fn`.
pub(crate) fn missing_pub_cap_diagnostic(f: &HirFn, cap: &str, call_span: Span) -> Diagnostic {
    let mut diag = Diagnostic::error(format!(
        "public function `{}` requires explicit `uses {{ {cap} }}` at package boundary",
        f.name
    ))
    .with_code("E0315")
    .with_primary(call_span, format!("requires capability `{cap}`"))
    .with_help(format!("add `uses {{ {cap} }}` to `pub fn {}`", f.name));
    if let Some(body) = &f.body {
        if f.needs.is_empty() {
            let insert_at = Span::new(body.span.file, body.span.start, body.span.start);
            diag = diag.with_suggestion(Suggestion {
                span: insert_at,
                replacement: format!("uses {{ {cap} }} "),
                message: format!("insert `uses {{ {cap} }}`"),
                applicability: Applicability::MachineApplicable,
            });
        }
    }
    diag
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_diagnostics::FileId;
    use slime_syntax::Edition;

    #[test]
    fn infer_private_uses_tracks_print_println_dbg_builtins() {
        let src = r#"
fn uses_print() { print("a") }
fn uses_println() { println("b") }
fn uses_dbg(x: i32) -> i32 { dbg(x) }
fn pure_fn(x: i32) -> i32 { x + 1 }
fn via_helper() { uses_println() }
"#;
        let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
        assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
        let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
        assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
        let inferred = infer_private_uses(&hir);
        let caps_of = |name: &str| {
            let (&id, _) = hir
                .fns
                .iter()
                .find(|(_, f)| f.name == name)
                .unwrap_or_else(|| panic!("missing fn `{name}`"));
            inferred.get(&id).cloned().unwrap_or_default()
        };
        assert!(caps_of("uses_print").contains("Console"));
        assert!(caps_of("uses_println").contains("Console"));
        assert!(caps_of("uses_dbg").contains("Console"));
        assert!(caps_of("via_helper").contains("Console"));
        assert!(!caps_of("pure_fn").contains("Console"));
    }

    #[test]
    fn infer_private_uses_skips_inactive_when_branch() {
        let src = r#"
fn mac_only() { println("mac") }
fn linux_only() -> i32 { 1i32 }
pub fn run() -> i32 {
    when target.os == "macos" {
        mac_only()
        0i32
    } else {
        linux_only()
    }
}
"#;
        let parsed = slime_syntax::parse_with_edition(FileId(0), src, Edition::V05);
        assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
        let mut hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
        assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
        hir.target_context = Some(slime_syntax::targets::TargetContext::from_profile(
            slime_syntax::targets::lookup_target_profile("linux-x86_64-gnu")
                .expect("linux-x86_64-gnu profile"),
            Default::default(),
        ));
        let inferred = infer_private_uses(&hir);
        let (&run_id, _) = hir
            .fns
            .iter()
            .find(|(_, f)| f.name == "run")
            .expect("missing run");
        assert!(
            !inferred.get(&run_id).is_some_and(|c| c.contains("Console")),
            "inactive macos branch must not infer Console on linux: {:?}",
            inferred.get(&run_id)
        );
        let active_src = r#"
fn linux_only() { println("linux") }
pub fn run() -> i32 {
    when target.os == "linux" {
        linux_only()
        0i32
    } else {
        1i32
    }
}
"#;
        let parsed_active = slime_syntax::parse_with_edition(FileId(0), active_src, Edition::V05);
        assert!(!parsed_active.diagnostics.has_errors(), "{:?}", parsed_active.diagnostics);
        let mut hir_active =
            slime_hir::lower_module(slime_hir::ModuleId(0), &parsed_active.module);
        assert!(!hir_active.diagnostics.has_errors(), "{:?}", hir_active.diagnostics);
        hir_active.target_context = hir.target_context.clone();
        let inferred_active = infer_private_uses(&hir_active);
        let (&active_run_id, _) = hir_active
            .fns
            .iter()
            .find(|(_, f)| f.name == "run")
            .expect("missing run");
        assert!(
            inferred_active
                .get(&active_run_id)
                .is_some_and(|c| c.contains("Console")),
            "active linux branch must infer Console on linux: {:?}",
            inferred_active.get(&active_run_id)
        );
    }
}
