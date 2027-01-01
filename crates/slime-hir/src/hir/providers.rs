//! Lexical provider discovery for capability checking and MIR requirements.
use super::*;

type Predicate<'a> = dyn FnMut(&[HirExpr], &HirBlock) -> bool + 'a;

impl HirBlock {
    /// Visit each provider list and its body. Stop if the visitor returns true.
    /// A closure has a separate function body and does not supply its caller.
    pub fn any_provider_scope(
        &self,
        mut visitor: impl FnMut(&[HirExpr], &HirBlock) -> bool,
    ) -> bool {
        in_block(self, &mut visitor)
    }
}

fn in_block(block: &HirBlock, visit: &mut Predicate<'_>) -> bool {
    block.stmts.iter().any(|stmt| match &stmt.kind {
        HirStmtKind::Let {
            init, else_branch, ..
        } => in_expr(init, visit) || else_branch.as_deref().is_some_and(|b| in_block(b, visit)),
        HirStmtKind::Assign { target, value, .. } => {
            in_expr(target, visit) || in_expr(value, visit)
        }
        HirStmtKind::Expr { expr, .. }
        | HirStmtKind::Defer { body: expr }
        | HirStmtKind::ErrDefer { body: expr } => in_expr(expr, visit),
        HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => false,
    }) || block.tail.as_deref().is_some_and(|e| in_expr(e, visit))
}

fn in_expr(expr: &HirExpr, visit: &mut Predicate<'_>) -> bool {
    use HirExprKind::*;
    match &expr.kind {
        Provide { providers, body } => {
            visit(providers, body)
                || providers.iter().any(|p| in_expr(p, visit))
                || in_block(body, visit)
        }
        Block(body) | Loop { body, .. } | ComptimeFor { body, .. } => in_block(body, visit),
        If {
            cond,
            then_branch,
            else_branch,
        } => {
            in_expr(cond, visit)
                || in_block(then_branch, visit)
                || else_branch.as_deref().is_some_and(|e| in_expr(e, visit))
        }
        When {
            then_branch,
            else_branch,
            ..
        } => {
            in_block(then_branch, visit)
                || else_branch.as_deref().is_some_and(|e| in_expr(e, visit))
        }
        While { cond, body, .. }
        | For {
            iter: cond, body, ..
        } => in_expr(cond, visit) || in_block(body, visit),
        Match { scrutinee, arms } => {
            in_expr(scrutinee, visit)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(|e| in_expr(e, visit))
                        || in_expr(&arm.body, visit)
                })
        }
        Call { callee, args, .. }
        | MethodCall {
            base: callee, args, ..
        } => in_expr(callee, visit) || args.iter().any(|arg| in_expr(&arg.value, visit)),
        EnumShorthand { args, .. } => args.iter().flatten().any(|arg| in_expr(&arg.value, visit)),
        Unary { expr: e, .. }
        | Try(e)
        | Field { base: e, .. }
        | FieldProject { base: e, .. }
        | TypeApply { expr: e, .. }
        | Return(Some(e))
        | Break { value: Some(e), .. }
        | Yield(e) => in_expr(e, visit),
        Binary { lhs, rhs, .. }
        | Index {
            base: lhs,
            index: rhs,
        }
        | ArrayRepeat {
            value: lhs,
            count: rhs,
            ..
        } => in_expr(lhs, visit) || in_expr(rhs, visit),
        Range { start, end, .. } => start.iter().chain(end).any(|e| in_expr(e, visit)),
        Tuple(parts) | Array(parts) => parts.iter().any(|e| in_expr(e, visit)),
        StructLit { fields, rest, .. } => {
            fields.iter().any(|(_, e, _)| in_expr(e, visit))
                || rest.as_deref().is_some_and(|e| in_expr(e, visit))
        }
        MapLit(entries) => entries
            .iter()
            .any(|(k, v)| in_expr(k, visit) || in_expr(v, visit)),
        Assert { cond, message } => {
            in_expr(cond, visit) || message.as_deref().is_some_and(|e| in_expr(e, visit))
        }
        FormatString { parts } => parts
            .iter()
            .any(|p| matches!(p,HirFormatPart::Expr{expr,..} if in_expr(expr,visit))),
        Return(None)
        | Break { value: None, .. }
        | Continue { .. }
        | Literal(_)
        | Path { .. }
        | Closure { .. }
        | Error => false,
    }
}
