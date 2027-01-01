use super::*;

pub(crate) fn collect_provided_caps_block(block: &HirBlock, caps: &mut CapabilitySet) {
    for stmt in &block.stmts {
        if let HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } = &stmt.kind
        {
            collect_provided_caps_expr(expr, caps);
        }
    }
    if let Some(ref tail) = block.tail {
        collect_provided_caps_expr(tail, caps);
    }
}

pub(crate) fn collect_provided_caps_expr(expr: &HirExpr, caps: &mut CapabilitySet) {
    match &expr.kind {
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                if let Some((name, _)) = super::super::fixed_clock::cap_binding(p) {
                    caps.insert(name.to_owned());
                } else if let Some(name) = extract_cap_name(p) {
                    caps.insert(name);
                }
            }
            collect_provided_caps_block(body, caps);
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => collect_provided_caps_block(b, caps),
        HirExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_provided_caps_block(then_branch, caps);
            if let Some(eb) = else_branch {
                collect_provided_caps_expr(eb, caps);
            }
        }
        _ => {}
    }
}

pub(crate) fn extract_cap_name(expr: &HirExpr) -> Option<String> {
    match &expr.kind {
        HirExprKind::Field { base, .. } | HirExprKind::MethodCall { base, .. } => {
            extract_cap_name(base)
        }
        HirExprKind::Path {
            res: Resolution::Builtin(b),
            ..
        } => b.capability_name().map(str::to_owned),
        HirExprKind::Path { segments, .. } => segments.first().cloned(),
        _ => None,
    }
}

pub(crate) fn block_uses_host_replay(block: &HirBlock) -> bool {
    block.stmts.iter().any(|s| match &s.kind {
        HirStmtKind::Let { init, else_branch, .. } => expr_uses_host_replay(init) || else_branch.as_deref().is_some_and(block_uses_host_replay),
        HirStmtKind::Assign { target, value, .. } => {
            expr_uses_host_replay(target) || expr_uses_host_replay(value)
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => expr_uses_host_replay(expr),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(expr_uses_host_replay)
}

pub(crate) fn expr_uses_host_replay(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Builtin(BuiltinSym::Tape | BuiltinSym::FnSimulate | BuiltinSym::FnReplay | BuiltinSym::FnLoadTape),
            ..
        } => true,
        HirExprKind::Try(e) | HirExprKind::Unary { expr: e, .. } | HirExprKind::Field { base: e, .. } => {
            expr_uses_host_replay(e)
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            expr_uses_host_replay(lhs) || expr_uses_host_replay(rhs)
        }
        HirExprKind::Call { callee, args, .. } => {
            expr_uses_host_replay(callee) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::MethodCall { base, args, .. } => {
            expr_uses_host_replay(base) || args.iter().any(|a| expr_uses_host_replay(&a.value))
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => block_uses_host_replay(b),
        HirExprKind::For { iter, body, .. } => {
            expr_uses_host_replay(iter) || block_uses_host_replay(body)
        }
        HirExprKind::While { cond, body, .. } => {
            expr_uses_host_replay(cond) || block_uses_host_replay(body)
        }
        HirExprKind::Match { scrutinee, arms } => {
            expr_uses_host_replay(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(expr_uses_host_replay)
                        || expr_uses_host_replay(&a.body)
                })
        }
        HirExprKind::Assert { cond, message } => {
            expr_uses_host_replay(cond) || message.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => es.iter().any(expr_uses_host_replay),
        HirExprKind::StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| expr_uses_host_replay(e))
                || rest.as_deref().is_some_and(expr_uses_host_replay)
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_uses_host_replay(cond)
                || block_uses_host_replay(then_branch)
                || else_branch.as_deref().is_some_and(expr_uses_host_replay)
        }
        _ => false,
    }
}
