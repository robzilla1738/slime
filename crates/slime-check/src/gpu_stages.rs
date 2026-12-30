//! Rebuild stage reachability even when incremental checking reuses helper bodies.
//! A new caller can make an unchanged helper invalid.
use super::*;

#[derive(Default)]
struct Uses {
    calls: Vec<DefId>,
    fragment: Vec<Span>,
    gpu_math: Vec<Span>,
    handles: Vec<Span>,
    captured: bool,
}

pub(super) fn validate(
    hir: &HirModule,
    functions: &[&HirFn],
    diagnostics: &mut DiagnosticBag,
) -> HashSet<DefId> {
    let mut graph = HashMap::new();
    let mut pending = Vec::new();
    let mut cpu = Uses::default();
    for f in functions {
        let mut uses = Uses::default();
        let mut handles = HashSet::new();
        for p in &f.params {
            if resource(p).is_some() {
                handles.insert(p.local);
                uses.handles.push(p.span);
            }
        }
        if let Some(body) = &f.body {
            Scan {
                hir,
                handles: &handles,
                uses: &mut uses,
                diagnostics,
            }
            .block(body);
        }
        graph.insert(f.def_id, uses);
        if let Some(stage) = f.attrs.gpu_stage {
            pending.push((f.def_id, Some(stage)));
        }
        if f.attrs.export.is_some() || f.name == "main" && f.attrs.gpu_stage.is_none() {
            pending.push((f.def_id, None));
        }
    }
    let empty = HashSet::new();
    let mut scan = Scan {
        hir,
        handles: &empty,
        uses: &mut cpu,
        diagnostics,
    };
    for f in functions {
        for p in &f.params {
            for expr in p.default.iter().chain(&p.refinement) {
                scan.expr(expr);
            }
        }
    }
    for t in &hir.tests {
        scan.block(&t.body);
    }
    for c in hir.consts.values() {
        if let Some(expr) = &c.value {
            scan.expr(expr);
        }
    }
    for span in cpu.gpu_math {
        error(diagnostics, span, "`fma` requires a GPU shader");
    }
    for span in cpu.fragment {
        error(
            diagnostics,
            span,
            "this operation requires a fragment shader",
        );
    }
    pending.extend(cpu.calls.into_iter().map(|id| (id, None)));
    let mut reached = HashMap::<DefId, HashSet<Option<GpuStage>>>::new();
    // Any function outside the shader graph is CPU code. Propagate its calls
    // too, including those to helpers shared with a shader.
    for seed_unreached in [false, true] {
        if seed_unreached {
            pending.extend(
                functions
                    .iter()
                    .filter(|f| !reached.contains_key(&f.def_id))
                    .map(|f| (f.def_id, None)),
            );
        }
        while let Some((id, stage)) = pending.pop() {
            if reached.entry(id).or_default().insert(stage) {
                if let Some(uses) = graph.get(&id) {
                    pending.extend(uses.calls.iter().map(|&callee| (callee, stage)));
                }
            }
        }
    }
    // Exclude exactly the helpers that depend on GPU-only operations from CPU MIR.
    // Pure math shared with CPU callers must keep its ordinary implementation.
    let mut callers = HashMap::<DefId, Vec<DefId>>::new();
    let mut required = Vec::new();
    for f in functions {
        let uses = &graph[&f.def_id];
        for &callee in &uses.calls {
            callers.entry(callee).or_default().push(f.def_id);
        }
        if !uses.fragment.is_empty() || !uses.handles.is_empty() || !uses.gpu_math.is_empty() {
            required.push(f.def_id);
        }
        let stages = &reached[&f.def_id];
        if stages.contains(&None) {
            for &span in &uses.gpu_math {
                error(diagnostics, span, "`fma` requires a GPU shader on every call path");
            }
            for &span in &uses.handles {
                error(
                    diagnostics,
                    span,
                    "GPU handles cannot be used by CPU functions",
                );
            }
        }
        if stages.iter().any(|s| *s != Some(GpuStage::Fragment)) {
            for &span in &uses.fragment {
                error(
                    diagnostics,
                    span,
                    "this operation requires a fragment shader on every call path",
                );
            }
        }
    }
    let mut shader_only = HashSet::new();
    while let Some(id) = required.pop() {
        if shader_only.insert(id) {
            if let Some(parents) = callers.get(&id) {
                required.extend(parents);
            }
        }
    }
    shader_only
}

struct Scan<'a> {
    hir: &'a HirModule,
    handles: &'a HashSet<LocalId>,
    uses: &'a mut Uses,
    diagnostics: &'a mut DiagnosticBag,
}

impl Scan<'_> {
    fn block(&mut self, block: &HirBlock) {
        for stmt in &block.stmts {
            match &stmt.kind {
                HirStmtKind::Let {
                    init, else_branch, ..
                } => {
                    self.expr(init);
                    if let Some(b) = else_branch {
                        self.block(b);
                    }
                }
                HirStmtKind::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => self.expr(expr),
                HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn handle(&self, expr: &HirExpr) -> bool {
        matches!(&expr.kind, HirExprKind::Path { res: Resolution::Local(id), .. } if self.handles.contains(id))
    }

    fn call(&mut self, callee: &HirExpr, args: &[HirCallArg]) {
        let target = match &callee.kind {
            HirExprKind::Path {
                res: Resolution::Def(id),
                ..
            } => self.hir.fns.get(id),
            _ => None,
        };
        if target.is_some_and(|f| f.attrs.gpu_stage.is_some()) {
            error(
                self.diagnostics,
                callee.span,
                "a shader entry cannot be invoked as a helper",
            );
        }
        self.expr(callee);
        for (i, arg) in args.iter().enumerate() {
            if self.handle(&arg.value)
                && arg.mode == ArgMode::Normal
                && arg.label.is_none()
                && target
                    .and_then(|f| f.params.get(i))
                    .and_then(resource)
                    .is_some()
            {
                self.uses.captured = true;
                continue;
            }
            self.expr(&arg.value);
        }
    }

    fn expr(&mut self, e: &HirExpr) {
        use HirExprKind::*;
        match &e.kind {
            Path {
                res: Resolution::Def(id),
                ..
            } if self.hir.fns.contains_key(id) => {
                self.uses.calls.push(*id);
            }
            Path {
                res:
                    Resolution::Builtin(
                        BuiltinSym::Dpdx
                        | BuiltinSym::Dpdy
                        | BuiltinSym::Fwidth
                        | BuiltinSym::Discard,
                    ),
                ..
            } => {
                self.uses.fragment.push(e.span);
            }
            Path {
                res: Resolution::Builtin(BuiltinSym::Fma),
                ..
            } => self.uses.gpu_math.push(e.span),
            Path { .. } if self.handle(e) => {
                error(
                    self.diagnostics,
                    e.span,
                    "a GPU handle can only be sampled or passed directly to a shader helper",
                );
            }
            MethodCall {
                base,
                method,
                method_span,
                args,
                ..
            } => {
                let handle = self.handle(base);
                self.uses.captured |= handle;
                if !handle {
                    self.expr(base);
                } else if matches!(method.as_str(), "sample" | "sample_grad" | "compare") {
                    self.uses.fragment.push(*method_span);
                }
                for (i, arg) in args.iter().enumerate() {
                    if handle && i == 0 && self.handle(&arg.value) {
                        continue;
                    }
                    self.expr(&arg.value);
                }
            }
            Call { callee, args, .. } => self.call(callee, args),
            Block(block) | Loop { body: block, .. } => self.block(block),
            Array(values) | Tuple(values) => values.iter().for_each(|v| self.expr(v)),
            MapLit(pairs) => {
                for (k, v) in pairs {
                    self.expr(k);
                    self.expr(v);
                }
            }
            EnumShorthand { args, .. } => {
                for a in args.iter().flatten() {
                    self.expr(&a.value);
                }
            }
            StructLit { fields, rest, .. } => {
                for (_, value, _) in fields {
                    self.expr(value);
                }
                if let Some(rest) = rest {
                    self.expr(rest);
                }
            }
            ArrayRepeat {
                value: lhs,
                count: rhs,
                ..
            }
            | Binary { lhs, rhs, .. }
            | Index {
                base: lhs,
                index: rhs,
            } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Closure { body, .. } => {
                let mut nested = Uses::default();
                Scan {
                    hir: self.hir,
                    handles: self.handles,
                    uses: &mut nested,
                    diagnostics: self.diagnostics,
                }
                .expr(body);
                if nested.captured || !nested.fragment.is_empty() {
                    error(
                        self.diagnostics,
                        e.span,
                        "shader operations cannot escape in a closure",
                    );
                }
                self.uses.calls.extend(nested.calls);
            }
            Unary { expr, .. }
            | Field { base: expr, .. }
            | Try(expr)
            | TypeApply { expr, .. }
            | Break { value: Some(expr), .. }
            | Return(Some(expr))
            | Yield(expr) => self.expr(expr),
            If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.expr(other);
                }
            }
            Assert { cond, message } => {
                self.expr(cond);
                if let Some(msg) = message {
                    self.expr(msg);
                }
            }
            For { iter, body, .. } | While { cond: iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            Provide { providers, body } => {
                for p in providers {
                    self.expr(p);
                }
                self.block(body);
            }
            Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    self.expr(&arm.body);
                }
            }
            Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start);
                }
                if let Some(end) = end {
                    self.expr(end);
                }
            }
            FieldProject { base, .. } => self.expr(base),
            FormatString { parts } => {
                for p in parts {
                    if let slime_hir::HirFormatPart::Expr { expr: inner, .. } = p {
                        self.expr(inner);
                    }
                }
            }
            ComptimeFor { body, .. } => self.block(body),
            When { then_branch, else_branch, .. } => {
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.expr(other);
                }
            }
            Path { .. }
            | Continue { .. }
            | Break { value: None, .. }
            | Return(None)
            | Literal(_)
            | Error => {}
        }
    }
}
