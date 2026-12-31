use super::*;

/// The same diagnostic is used when replaying unchanged argument bindings.
pub fn missing_argument(fn_name: &str, pname: &str, call_span: Span) -> Diagnostic {
    Diagnostic::error(format!("missing required argument `{pname}` in call to `{fn_name}`"))
        .with_code("E0309")
        .with_primary(call_span, format!("missing `{pname}`"))
}

pub(crate) fn pattern_name(pat: &HirPattern) -> Option<&str> {
    match &pat.kind {
        HirPatternKind::Binding { name, .. } => Some(name.as_str()),
        _ => None,
    }
}

pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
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

pub(crate) fn nearest_match<'a>(target: &str, candidates: &[&'a str]) -> Option<(&'a str, usize)> {
    candidates
        .iter()
        .copied()
        .map(|cand| (cand, edit_distance(target, cand)))
        .min_by_key(|&(_, dist)| dist)
}

pub(crate) fn find_interpolation_idents(s: &str) -> Vec<&str> {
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

pub(crate) fn is_ident_str(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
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
                HirStmtKind::Expr { expr, .. }
                | HirStmtKind::Defer { body: expr }
                | HirStmtKind::ErrDefer { body: expr } => {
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
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => collect_default_omitted_edges(hir, local_types, e, out),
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
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => walk_block(b, out),
        HirExprKind::If { cond, then_branch, else_branch } => {
            collect_default_omitted_edges(hir, local_types, cond, out);
            walk_block(then_branch, out);
            if let Some(eb) = else_branch { collect_default_omitted_edges(hir, local_types, eb, out); }
        }
        HirExprKind::While { cond, body, .. } => {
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
        HirExprKind::When { then_branch, else_branch, .. } => {
            walk_block(then_branch, out);
            if let Some(other) = else_branch {
                collect_default_omitted_edges(hir, local_types, other, out);
            }
        }
        _ => {}
    }
}


impl Checker<'_> {
    pub(crate) fn emit_unknown_variant(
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

    pub(crate) fn warn_discarded_send(&mut self, expr: &HirExpr) {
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

    pub(crate) fn invalid_pattern(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error(message.into())
            .with_code("E0320").with_primary(span, "invalid pattern for this value"));
    }

    pub(crate) fn warn_v04_interpolation_braces(&mut self, literal: &str, span: Span) {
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

    pub(crate) fn check_default_cycles(&mut self) {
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

    pub(crate) fn visit_default_cycle(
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

    pub(crate) fn type_mismatch(&mut self, span: Span, expected: &Ty, found: &Ty) {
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

#[cfg(test)]
mod tests;
