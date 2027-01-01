use super::*;

pub(crate) fn collect_pattern_locals(pat: &HirPattern, out: &mut Vec<HirLocalId>) {
    match &pat.kind {
        HirPatternKind::Binding { local, subpattern, .. } => {
            if !out.contains(local) {
                out.push(*local);
            }
            if let Some(sub) = subpattern {
                collect_pattern_locals(sub, out);
            }
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::Slice(ps) | HirPatternKind::Or(ps) => {
            for p in ps {
                collect_pattern_locals(p, out);
            }
        }
        HirPatternKind::Struct { fields, .. }
        | HirPatternKind::EnumShorthand { payload: HirEnumPatPayload::Struct { fields, .. }, .. } => {
            for f in fields {
                if let Some(id) = f.shorthand_local { out.push(id); }
                if let Some(inner) = &f.pattern { collect_pattern_locals(inner, out); }
            }
        }
        HirPatternKind::EnumShorthand { payload: HirEnumPatPayload::Tuple(fields), .. } |
        HirPatternKind::TupleStruct { fields, .. } => {
            for p in fields {
                collect_pattern_locals(p, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn collect_free_locals_block(block: &HirBlock, bound: &mut Vec<HirLocalId>, out: &mut Vec<HirLocalId>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let { pattern, init, else_branch, .. } => {
                collect_free_locals_expr(init, bound, out);
                if let Some(block) = else_branch { collect_free_locals_block(block, &mut bound.clone(), out); }
                collect_pattern_locals(pattern, bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                collect_free_locals_expr(target, bound, out);
                collect_free_locals_expr(value, bound, out);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_free_locals_expr(expr, bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_free_locals_expr(tail, bound, out);
    }
}

pub(crate) fn collect_free_locals_expr(expr: &HirExpr, bound: &[HirLocalId], out: &mut Vec<HirLocalId>) {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(hl),
            ..
        } => {
            if !bound.contains(hl) && !out.contains(hl) {
                out.push(*hl);
            }
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            let mut inner = bound.to_vec();
            collect_free_locals_block(b, &mut inner, out);
        }
        HirExprKind::Binary { lhs, rhs, .. } => {
            collect_free_locals_expr(lhs, bound, out);
            collect_free_locals_expr(rhs, bound, out);
        }
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_free_locals_expr(e, bound, out),
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    collect_free_locals_expr(expr, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut inner = bound.to_vec();
            inner.push(*binder);
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            let mut inner = bound.to_vec();
            collect_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::Index { base, index } => {
            collect_free_locals_expr(base, bound, out);
            collect_free_locals_expr(index, bound, out);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_free_locals_expr(s, bound, out);
            }
            if let Some(e) = end {
                collect_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_free_locals_expr(value, bound, out);
            collect_free_locals_expr(count, bound, out);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_free_locals_expr(k, bound, out);
                collect_free_locals_expr(v, bound, out);
            }
        }
        HirExprKind::For { binders, iter, body, .. } => {
            collect_free_locals_expr(iter, bound, out);
            let mut inner = bound.to_vec();
            for (_, p) in binders {
                collect_pattern_locals(p, &mut inner);
            }
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_free_locals_expr(scrutinee, bound, out);
            for a in arms {
                let mut inner = bound.to_vec();
                collect_pattern_locals(&a.pattern, &mut inner);
                if let Some(ref g) = a.guard {
                    collect_free_locals_expr(g, &inner, out);
                }
                collect_free_locals_expr(&a.body, &inner, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut inner = bound.to_vec();
            for (_, p, _) in params {
                collect_pattern_locals(p, &mut inner);
            }
            collect_free_locals_expr(body, &inner, out);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_free_locals_expr(p, bound, out);
            }
            let mut inner = bound.to_vec();
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_free_locals_expr(e, bound, out);
            }
            if let Some(r) = rest {
                collect_free_locals_expr(r, bound, out);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_free_locals_expr(callee, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall { base, args, .. } => {
            collect_free_locals_expr(base, bound, out);
            for a in args {
                collect_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => {
            collect_free_locals_expr(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_free_locals_expr(cond, bound, out);
            if let Some(m) = message {
                collect_free_locals_expr(m, bound, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn root_local_in_expr(expr: &HirExpr) -> Option<HirLocalId> {
    match &expr.kind {
        HirExprKind::Path {
            res: Resolution::Local(lid),
            ..
        } => Some(*lid),
        HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } => {
            root_local_in_expr(base)
        }
        _ => None,
    }
}

pub(crate) fn record_mut_local(lid: HirLocalId, bound: &[HirLocalId], out: &mut Vec<HirLocalId>) {
    if !bound.contains(&lid) && !out.contains(&lid) {
        out.push(lid);
    }
}

pub(crate) fn collect_mut_free_locals_block(
    block: &HirBlock,
    bound: &mut Vec<HirLocalId>,
    out: &mut Vec<HirLocalId>,
) {
    let saved = bound.len();
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Let {
                pattern,
                init,
                else_branch,
                ..
            } => {
                collect_mut_free_locals_expr(init, bound, out);
                if let Some(eb) = else_branch {
                    let mut inner = bound.clone();
                    collect_mut_free_locals_block(eb, &mut inner, out);
                }
                collect_pattern_locals(pattern, bound);
            }
            HirStmtKind::Assign { target, value, .. } => {
                if let Some(lid) = root_local_in_expr(target) {
                    record_mut_local(lid, bound, out);
                }
                collect_mut_free_locals_expr(target, bound, out);
                collect_mut_free_locals_expr(value, bound, out);
            }
            HirStmtKind::Expr { expr, .. }
            | HirStmtKind::Defer { body: expr }
            | HirStmtKind::ErrDefer { body: expr } => collect_mut_free_locals_expr(expr, bound, out),
            HirStmtKind::WorkgroupVar { .. } | HirStmtKind::Item => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_mut_free_locals_expr(tail, bound, out);
    }
    bound.truncate(saved);
}

pub(crate) fn collect_mut_free_locals_expr(
    expr: &HirExpr,
    bound: &[HirLocalId],
    out: &mut Vec<HirLocalId>,
) {
    match &expr.kind {
        HirExprKind::Unary { expr: e, .. }
        | HirExprKind::Try(e)
        | HirExprKind::Field { base: e, .. }
        | HirExprKind::FieldProject { base: e, .. }
        | HirExprKind::TypeApply { expr: e, .. } => collect_mut_free_locals_expr(e, bound, out),
        HirExprKind::EnumShorthand { args: Some(args), .. } => {
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::FormatString { parts } => {
            for part in parts {
                if let slime_hir::HirFormatPart::Expr { expr, .. } = part {
                    collect_mut_free_locals_expr(expr, bound, out);
                }
            }
        }
        HirExprKind::ComptimeFor { binder, body, .. } => {
            let mut inner = bound.to_vec();
            inner.push(*binder);
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::When { then_branch, else_branch, .. } => {
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_mut_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::Binary { lhs, rhs, .. }
        | HirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_mut_free_locals_expr(lhs, bound, out);
            collect_mut_free_locals_expr(rhs, bound, out);
        }
        HirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_mut_free_locals_expr(s, bound, out);
            }
            if let Some(e) = end {
                collect_mut_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::ArrayRepeat { value, count, .. } => {
            collect_mut_free_locals_expr(value, bound, out);
            collect_mut_free_locals_expr(count, bound, out);
        }
        HirExprKind::MapLit(entries) => {
            for (k, v) in entries {
                collect_mut_free_locals_expr(k, bound, out);
                collect_mut_free_locals_expr(v, bound, out);
            }
        }
        HirExprKind::For { binders, iter, body, .. } => {
            collect_mut_free_locals_expr(iter, bound, out);
            let mut inner = bound.to_vec();
            for (_, p) in binders {
                collect_pattern_locals(p, &mut inner);
            }
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Match { scrutinee, arms } => {
            collect_mut_free_locals_expr(scrutinee, bound, out);
            for a in arms {
                let mut inner = bound.to_vec();
                collect_pattern_locals(&a.pattern, &mut inner);
                if let Some(ref g) = a.guard {
                    collect_mut_free_locals_expr(g, &inner, out);
                }
                collect_mut_free_locals_expr(&a.body, &inner, out);
            }
        }
        HirExprKind::Closure { params, body, .. } => {
            let mut inner = bound.to_vec();
            for (_, p, _) in params {
                collect_pattern_locals(p, &mut inner);
            }
            collect_mut_free_locals_expr(body, &inner, out);
        }
        HirExprKind::Provide { providers, body } => {
            for p in providers {
                collect_mut_free_locals_expr(p, bound, out);
            }
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Tuple(es) | HirExprKind::Array(es) => {
            for e in es {
                collect_mut_free_locals_expr(e, bound, out);
            }
        }
        HirExprKind::StructLit { fields, rest, .. } => {
            for (_, e, _) in fields {
                collect_mut_free_locals_expr(e, bound, out);
            }
            if let Some(r) = rest {
                collect_mut_free_locals_expr(r, bound, out);
            }
        }
        HirExprKind::Call { callee, args, .. } => {
            collect_mut_free_locals_expr(callee, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::MethodCall {
            base, method, args, ..
        } => {
            if matches!(
                method.as_str(),
                "push"
                    | "push_str"
                    | "push_scalar"
                    | "pop"
                    | "next"
                    | "clear"
                    | "reserve"
                    | "insert"
                    | "try_insert"
                    | "remove"
                    | "swap_remove"
                    | "set"
                    | "retain_mut"
                    | "retain_id_mut"
                    | "for_each_pair_mut"
                    | "for_each_pair_id_mut"
                    | "with_mut"
                    | "pair_mut"
                    | "refill"
                    | "reset"
                    | "write"
                    | "write_all"
                    | "swap"
                    | "fill"
                    | "copy_from"
                    | "sort_by"
                    | "sort_by_key"
            ) {
                if let Some(lid) = root_local_in_expr(base) {
                    record_mut_local(lid, bound, out);
                }
            }
            collect_mut_free_locals_expr(base, bound, out);
            for a in args {
                if a.mode == ArgMode::Mut {
                    if let Some(lid) = root_local_in_expr(&a.value) {
                        record_mut_local(lid, bound, out);
                    }
                }
                collect_mut_free_locals_expr(&a.value, bound, out);
            }
        }
        HirExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_mut_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(then_branch, &mut inner, out);
            if let Some(eb) = else_branch {
                collect_mut_free_locals_expr(eb, bound, out);
            }
        }
        HirExprKind::While { cond, body, .. } => {
            collect_mut_free_locals_expr(cond, bound, out);
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(body, &mut inner, out);
        }
        HirExprKind::Block(b) | HirExprKind::Loop { body: b, .. } => {
            let mut inner = bound.to_vec();
            collect_mut_free_locals_block(b, &mut inner, out);
        }
        HirExprKind::Return(Some(e))
        | HirExprKind::Break { value: Some(e), .. }
        | HirExprKind::Yield(e) => {
            collect_mut_free_locals_expr(e, bound, out);
        }
        HirExprKind::Assert { cond, message } => {
            collect_mut_free_locals_expr(cond, bound, out);
            if let Some(m) = message {
                collect_mut_free_locals_expr(m, bound, out);
            }
        }
        _ => {}
    }
}
