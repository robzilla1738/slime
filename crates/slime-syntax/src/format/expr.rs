//! Formatting for blocks, statements and expressions.

use super::*;

impl Formatter {
    pub(super) fn fmt_block(&mut self, block: &Block) {
        if block.stmts.is_empty() && block.tail.is_none() {
            self.out.push_str("{}");
            return;
        }
        self.out.push_str("{\n");
        self.indent += 1;
        for stmt in &block.stmts {
            self.fmt_stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.write_indent();
            self.fmt_expr(tail, ExprCtx::Normal);
            self.out.push('\n');
        }
        self.indent -= 1;
        self.write_indent();
        self.out.push('}');
    }

    pub(super) fn fmt_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let {
                is_mut,
                pattern,
                ty,
                from_clause,
                init,
                else_branch,
            } => {
                self.write_indent();
                self.out.push_str(if *is_mut { "let mut " } else { "let " });
                self.fmt_pattern(pattern);
                if let Some(t) = ty {
                    self.out.push_str(": ");
                    self.fmt_type(t);
                }
                if let Some(from) = from_clause {
                    self.out.push(' ');
                    self.fmt_from_clause(from);
                }
                self.out.push_str(" = ");
                self.fmt_expr(init, ExprCtx::Normal);
                if let Some(fallback) = else_branch {
                    self.out.push_str(" else ");
                    self.fmt_block(fallback);
                }
                self.out.push('\n');
            }
            StmtKind::Assign { target, op, value } => {
                self.write_indent();
                self.fmt_expr(target, ExprCtx::Normal);
                let _ = write!(self.out, " {} ", op.as_str());
                self.fmt_expr(value, ExprCtx::Normal);
                self.out.push('\n');
            }
            StmtKind::Expr { expr, has_semi } => {
                self.write_indent();
                self.fmt_expr(expr, ExprCtx::Normal);
                if *has_semi {
                    self.out.push(';');
                }
                self.out.push('\n');
            }
            StmtKind::WorkgroupVar { name, ty } => {
                self.out.push_str("@workgroup_var var ");
                self.out.push_str(&name.name);
                self.out.push_str(": ");
                self.fmt_type(ty);
                self.out.push('\n');
            }
            StmtKind::Defer { body } => {
                self.write_indent();
                self.out.push_str("defer ");
                self.fmt_expr(body, ExprCtx::Normal);
                self.out.push('\n');
            }
            StmtKind::ErrDefer { body } => {
                self.write_indent();
                self.out.push_str("errdefer ");
                self.fmt_expr(body, ExprCtx::Normal);
                self.out.push('\n');
            }
            StmtKind::Item(item) => self.fmt_item(item),
            StmtKind::Empty => {}
        }
    }

    pub(super) fn fmt_expr(&mut self, expr: &Expr, ctx: ExprCtx) {
        let wrap = matches!(ctx, ExprCtx::NoStruct) && matches!(expr.kind, ExprKind::StructLit { .. });
        if wrap {
            self.out.push('(');
        }
        match &expr.kind {
            ExprKind::Literal(Literal::String(s)) if self.edition == Edition::V05 => {
                self.out.push('"');
                write_string_content(&mut self.out, s, true);
                self.out.push('"');
            }
            ExprKind::Literal(lit) => self.fmt_literal(lit),
            ExprKind::Path(path) => self.fmt_path(path),
            ExprKind::EnumShorthand { name, args } => {
                self.out.push('.');
                self.out.push_str(&name.name);
                if let Some(args) = args {
                    self.fmt_call_args(args);
                }
            }
            ExprKind::Tuple(elems) => {
                self.out.push('(');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(el, ExprCtx::Normal);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            ExprKind::Array(elems) => {
                self.out.push('[');
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(el, ExprCtx::Normal);
                }
                self.out.push(']');
            }
            ExprKind::ArrayRepeat { value, count } => {
                self.out.push('[');
                self.fmt_expr(value, ExprCtx::Normal);
                self.out.push_str("; ");
                self.fmt_expr(count, ExprCtx::Normal);
                self.out.push(']');
            }
            ExprKind::MapLit(entries) => {
                self.out.push('[');
                for (i, entry) in entries.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_expr(&entry.key, ExprCtx::Normal);
                    self.out.push_str(" => ");
                    self.fmt_expr(&entry.value, ExprCtx::Normal);
                }
                self.out.push(']');
            }
            ExprKind::StructLit { path, fields, rest } => {
                self.fmt_path(path);
                self.out.push(' ');
                self.fmt_braced_list(fields.len() + usize::from(rest.is_some()), true, expr.span, |f, i| {
                    if let Some(field) = fields.get(i) {
                        f.out.push_str(&field.name.name);
                        if let Some(val) = &field.value {
                            f.out.push_str(": ");
                            f.fmt_expr(val, ExprCtx::Normal);
                        }
                    } else if let Some(r) = rest {
                        f.out.push_str("..");
                        f.fmt_expr(r, ExprCtx::Normal);
                    }
                });
            }
            ExprKind::Unary { op, expr: inner } => {
                self.out.push_str(op.as_str());
                let need_paren = expr_prec(inner) < 21;
                if need_paren {
                    self.out.push('(');
                }
                self.fmt_expr(inner, ctx);
                if need_paren {
                    self.out.push(')');
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l_bp, r_bp) = op.binding_power();
                // Equal-precedence comparisons need parentheses on both sides.
                self.fmt_child_bp(lhs, l_bp, ctx, op.is_comparison());
                let _ = write!(self.out, " {} ", op.as_str());
                self.fmt_child_bp(rhs, r_bp, ctx, true);
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                if let Some(s) = start {
                    self.fmt_child_bp(s, 7, ctx, false);
                }
                self.out.push_str(if *inclusive { "..=" } else { ".." });
                if let Some(e) = end {
                    if needs_range_end_parens(e) {
                        self.out.push('(');
                        self.fmt_expr(e, ExprCtx::Normal);
                        self.out.push(')');
                    } else {
                        self.fmt_child_bp(e, 8, ctx, true);
                    }
                }
            }
            ExprKind::Try { expr: inner } => {
                self.fmt_postfix_base(inner, ctx);
                self.out.push('?');
            }
            ExprKind::Field { base, field } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('.');
                self.out.push_str(&field.name);
            }
            ExprKind::FieldProject { base, field_var } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push_str(".(");
                self.out.push_str(&field_var.name);
                self.out.push(')');
            }
            ExprKind::MethodCall {
                base,
                method,
                turbofish,
                args,
            } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('.');
                self.out.push_str(&method.name);
                if !turbofish.is_empty() {
                    self.out.push('.');
                    self.fmt_generic_args(turbofish);
                }
                self.fmt_call_args(args);
            }
            ExprKind::TypeApply { expr: inner, args } => {
                self.fmt_postfix_base(inner, ctx);
                self.out.push('.');
                self.fmt_generic_args(args);
            }
            ExprKind::Call {
                callee,
                turbofish,
                args,
            } => {
                if turbofish.is_empty() && !args.is_empty() {
                    if let ExprKind::Path(p) = &callee.kind {
                        if p.segments.len() == 1 {
                            match p.segments[0].ident.name.as_str() {
                                "__slime_tasks" | "__slime_race" => {
                                    if let ExprKind::Block(b) = &args[0].value.kind {
                                        let kw = if p.segments[0].ident.name == "__slime_race" {
                                            "race"
                                        } else {
                                            "tasks"
                                        };
                                        self.out.push_str(kw);
                                        if args.len() > 1 {
                                            self.fmt_call_args(&args[1..]);
                                        }
                                        self.out.push(' ');
                                        self.fmt_block(b);
                                        if wrap { self.out.push(')'); }
                                        return;
                                    }
                                }
                                "__slime_select" => {
                                    self.out.push_str("select {\n");
                                    self.indent += 1;
                                    for arg in args {
                                        self.write_indent();
                                        match arg.label.as_ref().map(|l| l.name.as_str()) {
                                            Some("default") => {
                                                self.out.push_str("default => ");
                                                self.fmt_expr(&arg.value, ExprCtx::Normal);
                                            }
                                            Some("timeout") => {
                                                if let ExprKind::Tuple(items) = &arg.value.kind {
                                                    if items.len() == 2 {
                                                        self.out.push_str("timeout(");
                                                        self.fmt_expr(&items[0], ExprCtx::Normal);
                                                        self.out.push_str(") => ");
                                                        self.fmt_expr(&items[1], ExprCtx::Normal);
                                                    }
                                                }
                                            }
                                            _ => {
                                                if let ExprKind::Tuple(items) = &arg.value.kind {
                                                    if items.len() == 2 {
                                                        self.fmt_expr(&items[0], ExprCtx::Normal);
                                                        self.out.push_str(" => ");
                                                        self.fmt_expr(&items[1], ExprCtx::Normal);
                                                    }
                                                }
                                            }
                                        }
                                        self.out.push('\n');
                                    }
                                    self.indent -= 1;
                                    self.write_indent();
                                    self.out.push('}');
                                    if wrap { self.out.push(')'); }
                                    return;
                                }
                                "__slime_spawn" if args.len() == 1 => {
                                    if let ExprKind::Closure { body, .. } = &args[0].value.kind {
                                        if let ExprKind::Block(b) = &body.kind {
                                            self.out.push_str("spawn ");
                                            self.fmt_block(b);
                                            if wrap { self.out.push(')'); }
                                            return;
                                        }
                                    }
                                }
                                "__slime_par_for" if args.len() == 1 => {
                                    self.out.push_str("par ");
                                    self.fmt_expr(&args[0].value, ctx);
                                    if wrap { self.out.push(')'); }
                                    return;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                self.fmt_postfix_base(callee, ctx);
                if !turbofish.is_empty() {
                    self.out.push('.');
                    self.fmt_generic_args(turbofish);
                }
                self.fmt_call_args(args);
            }
            ExprKind::Index { base, index } => {
                self.fmt_postfix_base(base, ctx);
                self.out.push('[');
                self.fmt_expr(index, ExprCtx::Normal);
                self.out.push(']');
            }
            ExprKind::Block(b) => self.fmt_block(b),
            ExprKind::If {
                pattern,
                cond,
                then_branch,
                else_branch,
            } => {
                self.out.push_str("if ");
                if let Some(pattern) = pattern {
                    self.out.push_str("let ");
                    self.fmt_pattern(pattern);
                    self.out.push_str(" = ");
                }
                self.fmt_expr(cond, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(then_branch);
                if let Some(eb) = else_branch {
                    self.out.push_str(" else ");
                    match eb {
                        ElseBranch::Block(b) => self.fmt_block(b),
                        ElseBranch::If(e) => self.fmt_expr(e, ExprCtx::Normal),
                    }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.out.push_str("match ");
                self.fmt_expr(scrutinee, ExprCtx::NoStruct);
                if arms.is_empty() {
                    self.out.push_str(" {}");
                } else {
                    self.out.push_str(" {\n");
                    self.indent += 1;
                    for arm in arms {
                        self.fmt_match_arm(arm);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push('}');
                }
            }
            ExprKind::For {
                label,
                binders,
                iter,
                body,
            } => {
                if let Some(l) = label {
                    let _ = write!(self.out, "'{}: ", l.name);
                }
                self.out.push_str("for ");
                for (i, b) in binders.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.fmt_for_binder(b);
                }
                self.out.push_str(" in ");
                self.fmt_expr(iter, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(body);
            }
            ExprKind::While {
                label,
                pattern,
                cond,
                body,
            } => {
                if let Some(l) = label {
                    let _ = write!(self.out, "'{}: ", l.name);
                }
                self.out.push_str("while ");
                if let Some(pat) = pattern {
                    self.out.push_str("let ");
                    self.fmt_pattern(pat);
                    self.out.push_str(" = ");
                }
                self.fmt_expr(cond, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(body);
            }
            ExprKind::Loop { label, body } => {
                if let Some(l) = label {
                    let _ = write!(self.out, "'{}: ", l.name);
                }
                self.out.push_str("loop ");
                self.fmt_block(body);
            }
            ExprKind::Break { label, value } => {
                self.out.push_str("break");
                if let Some(l) = label {
                    let _ = write!(self.out, " '{}", l.name);
                }
                if let Some(v) = value {
                    self.out.push(' ');
                    self.fmt_expr(v, ctx);
                }
            }
            ExprKind::Continue { label } => {
                self.out.push_str("continue");
                if let Some(l) = label {
                    let _ = write!(self.out, " '{}", l.name);
                }
            }
            ExprKind::Yield { value } => {
                self.out.push_str("yield ");
                self.fmt_expr(value, ctx);
            }
            ExprKind::Return { value } => {
                self.out.push_str("return");
                if let Some(v) = value {
                    self.out.push(' ');
                    self.fmt_expr(v, ctx);
                }
            }
            ExprKind::Assert { cond, message } => {
                self.out.push_str("assert ");
                self.fmt_expr(cond, ctx);
                if let Some(m) = message {
                    self.out.push_str(", ");
                    self.fmt_expr(m, ExprCtx::Normal);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                if params.is_empty() {
                    self.out.push_str("||");
                } else {
                    self.out.push('|');
                    for (i, p) in params.iter().enumerate() {
                        if i > 0 {
                            self.out.push_str(", ");
                        }
                        self.fmt_closure_param(p);
                    }
                    self.out.push('|');
                }
                if let Some(r) = ret {
                    self.out.push_str(" -> ");
                    self.fmt_type(r);
                }
                self.out.push(' ');
                self.fmt_expr(body, ExprCtx::Normal);
            }
            ExprKind::Provide { providers, body } => {
                self.out.push_str("with { ");
                for (i, p) in providers.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    if let ExprKind::Call { callee, args, .. } = &p.kind {
                        if args.len() == 1 {
                            if let Some(lbl) = &args[0].label {
                                if matches!(lbl.name.as_str(), "provide" | "provide_dyn") {
                                    self.fmt_expr(callee, ExprCtx::Normal);
                                    self.out.push_str(": ");
                                    if lbl.name == "provide_dyn" {
                                        self.out.push_str("dyn ");
                                    }
                                    self.fmt_expr(&args[0].value, ExprCtx::Normal);
                                    continue;
                                }
                            }
                        }
                    }
                    self.fmt_expr(p, ExprCtx::Normal);
                }
                self.out.push_str(" } ");
                self.fmt_block(body);
            }
            ExprKind::FormatString { parts } => {
                self.out.push('"');
                for part in parts {
                    match part {
                        FormatPart::Literal(s) => write_string_content(&mut self.out, s, true),
                        FormatPart::Expr { expr, spec, .. } => {
                            self.out.push('{');
                            self.fmt_expr(expr, ExprCtx::Normal);
                            if let Some(sp) = spec {
                                self.out.push(':');
                                self.out.push_str(sp);
                            }
                            self.out.push('}');
                        }
                    }
                }
                self.out.push('"');
            }
            ExprKind::ComptimeFor {
                binder,
                target,
                kind,
                body,
            } => {
                if *kind == ReflectKind::Block {
                    self.out.push_str("comptime ");
                    self.fmt_block(body);
                } else {
                    self.out.push_str("comptime for ");
                    self.out.push_str(&binder.name);
                    self.out.push_str(" in ");
                    self.fmt_type(target);
                    self.out.push_str(match kind {
                        ReflectKind::Fields => ".fields ",
                        ReflectKind::Variants => ".variants ",
                        ReflectKind::Block => unreachable!(),
                    });
                    self.fmt_block(body);
                }
            }
            ExprKind::When {
                cond,
                then_branch,
                else_branch,
            } => {
                self.out.push_str("when ");
                self.fmt_expr(cond, ExprCtx::NoStruct);
                self.out.push(' ');
                self.fmt_block(then_branch);
                if let Some(other) = else_branch {
                    self.out.push_str(" else ");
                    self.fmt_expr(other, ExprCtx::Normal);
                }
            }
            ExprKind::Error => self.out.push_str("/* error */"),
        }
        if wrap {
            self.out.push(')');
        }
    }

    pub(super) fn fmt_child_bp(&mut self, child: &Expr, parent_bp: u8, ctx: ExprCtx, wrap_equal: bool) {
        let child_prec = expr_prec(child);
        let need_paren = if wrap_equal {
            child_prec <= parent_bp
        } else {
            child_prec < parent_bp
        };
        if need_paren {
            self.out.push('(');
            self.fmt_expr(child, ExprCtx::Normal);
            self.out.push(')');
        } else {
            self.fmt_expr(child, ctx);
        }
    }

    pub(super) fn fmt_postfix_base(&mut self, base: &Expr, ctx: ExprCtx) {
        let need_paren = expr_prec(base) < 22
            || matches!(
                base.kind,
                ExprKind::Closure { .. }
                    | ExprKind::Range { .. }
                    | ExprKind::Return { .. }
                    | ExprKind::Break { .. }
                    | ExprKind::Yield { .. }
                    | ExprKind::Assert { .. }
            );
        if need_paren {
            self.out.push('(');
            self.fmt_expr(base, ExprCtx::Normal);
            self.out.push(')');
        } else {
            self.fmt_expr(base, ctx);
        }
    }

    pub(super) fn fmt_call_args(&mut self, args: &[CallArg]) {
        self.out.push('(');
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            if let Some(label) = &arg.label {
                let _ = write!(self.out, "{}: ", label.name);
            }
            match arg.mode {
                ArgMode::Normal => {}
                ArgMode::Mut => self.out.push_str("mut "),
                ArgMode::Take => self.out.push_str("take "),
            }
            self.fmt_expr(&arg.value, ExprCtx::Normal);
        }
        self.out.push(')');
    }

    pub(super) fn fmt_match_arm(&mut self, arm: &MatchArm) {
        self.write_indent();
        self.fmt_pattern(&arm.pattern);
        if let Some(g) = &arm.guard {
            self.out.push_str(" if ");
            self.fmt_expr(g, ExprCtx::NoStruct);
        }
        self.out.push_str(" => ");
        self.fmt_expr(&arm.body, ExprCtx::Normal);
        self.out.push_str(",\n");
    }

    pub(super) fn fmt_for_binder(&mut self, b: &ForBinder) {
        if b.is_mut {
            self.out.push_str("mut ");
        }
        self.fmt_pattern(&b.pattern);
    }

    pub(super) fn fmt_closure_param(&mut self, p: &ClosureParam) {
        match p.mode {
            ParamMode::Read => {}
            ParamMode::Mut => self.out.push_str("mut "),
            ParamMode::Take => self.out.push_str("take "),
        }
        self.fmt_pattern(&p.pattern);
        if let Some(ty) = &p.ty {
            self.out.push_str(": ");
            self.fmt_type(ty);
        }
    }

}

fn needs_range_end_parens(expr: &Expr) -> bool {
    // Match `starts_expr_after_range()` in `forms/expression/mod.rs`: any range
    // endpoint whose leftmost token cannot start after `..`/`..=` needs parens.
    match &expr.kind {
        ExprKind::Block(_)
        | ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::For { .. }
        | ExprKind::While { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Yield { .. }
        | ExprKind::Return { .. }
        | ExprKind::Assert { .. }
        | ExprKind::Closure { .. }
        | ExprKind::Provide { .. }
        | ExprKind::ComptimeFor { .. }
        | ExprKind::When { .. } => true,
        ExprKind::Binary { lhs, .. } => needs_range_end_parens(lhs),
        ExprKind::Try { expr: inner }
        | ExprKind::Field { base: inner, .. }
        | ExprKind::FieldProject { base: inner, .. }
        | ExprKind::MethodCall { base: inner, .. }
        | ExprKind::TypeApply { expr: inner, .. }
        | ExprKind::Call { callee: inner, .. }
        | ExprKind::Index { base: inner, .. } => needs_range_end_parens(inner),
        _ => false,
    }
}

fn expr_prec(expr: &Expr) -> u8 {
    match &expr.kind {
        ExprKind::Binary { op, .. } => op.binding_power().0,
        ExprKind::Range { .. } => 7,
        ExprKind::Unary { op: UnaryOp::Neg | UnaryOp::Not | UnaryOp::BitNot, .. } => 21,
        ExprKind::Closure { .. }
        | ExprKind::Return { .. }
        | ExprKind::Break { .. }
        | ExprKind::Yield { .. }
        | ExprKind::Assert { .. } => 0,
        _ => 25,
    }
}
