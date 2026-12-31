//! Map each method token to its checked receiver so equal spellings cannot
//! certify unrelated conformance rows. One NUL-separated batch uses one process.
use slime_check::{CheckResult, Ty, check_module};
use slime_diagnostics::SourceMap;
use slime_hir::{
    HirBlock, HirExpr, HirExprKind as E, HirFormatPart, HirModule, HirStmtKind as S, ModuleId,
    Resolution, lower_module,
};
use std::io::{self, Read};

fn main() -> io::Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    for (index, source) in input.split('\0').enumerate() {
        let file = SourceMap::new().add_file("conformance.slime", source);
        let parsed = slime_syntax::parse(file, source);
        let hir = lower_module(ModuleId(0), &parsed.module);
        let checked = check_module(&hir);
        let visitor = Receivers {
            index,
            hir: &hir,
            checked: &checked,
        };
        for function in hir.fns.values().filter(|f| f.span.file == file) {
            if let Some(body) = &function.body {
                visitor.block(body);
            }
        }
    }
    Ok(())
}

struct Receivers<'a> {
    index: usize,
    hir: &'a HirModule,
    checked: &'a CheckResult,
}

impl Receivers<'_> {
    fn receiver(&self, base: &HirExpr) -> String {
        match &base.kind {
            E::Path {
                segments,
                res: Resolution::Builtin(_),
            } => return segments.join("."),
            E::TypeApply { expr, .. } => return self.receiver(expr),
            E::Range { .. } => return "Range".into(),
            _ => {}
        }
        let Some(ty) = self.checked.expr_types.get(&base.id) else {
            return "?".into();
        };
        match ty {
            Ty::Array(..) => "Array".into(),
            Ty::Slice(_) => "Slice".into(),
            Ty::Named(..) | Ty::DynTrait(..) => "<user type>".into(),
            _ => ty.display(self.hir).split('<').next().unwrap_or("?").into(),
        }
    }

    fn block(&self, body: &HirBlock) {
        for statement in &body.stmts {
            match &statement.kind {
                S::Let {
                    init, else_branch, ..
                } => {
                    self.expr(init);
                    if let Some(block) = else_branch {
                        self.block(block);
                    }
                }
                S::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                S::Expr { expr, .. }
                | S::Defer { body: expr }
                | S::ErrDefer { body: expr } => self.expr(expr),
                S::WorkgroupVar { .. } | S::Item => {}
            }
        }
        if let Some(expr) = &body.tail {
            self.expr(expr);
        }
    }

    fn expr(&self, node: &HirExpr) {
        match &node.kind {
            E::MethodCall {
                base,
                method_span,
                method,
                args,
                ..
            } => {
                println!(
                    "{}\t{}\t{}\t{}",
                    self.index,
                    method_span.start,
                    method,
                    self.receiver(base)
                );
                self.expr(base);
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            E::Call { callee, args, .. } => {
                self.expr(callee);
                for arg in args {
                    self.expr(&arg.value);
                }
            }
            E::EnumShorthand { args, .. } => {
                for arg in args.iter().flatten() {
                    self.expr(&arg.value);
                }
            }
            E::Tuple(items) | E::Array(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            E::ArrayRepeat {
                value: lhs,
                count: rhs,
                ..
            }
            | E::Binary { lhs, rhs, .. }
            | E::Index {
                base: lhs,
                index: rhs,
            } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            E::MapLit(pairs) => {
                for (k, v) in pairs {
                    self.expr(k);
                    self.expr(v);
                }
            }
            E::StructLit { fields, rest, .. } => {
                for (_, field, _) in fields {
                    self.expr(field);
                }
                if let Some(rest) = rest {
                    self.expr(rest);
                }
            }
            E::Field { base, .. }
            | E::FieldProject { base, .. }
            | E::Unary { expr: base, .. }
            | E::Try(base)
            | E::TypeApply { expr: base, .. }
            | E::Closure { body: base, .. } => self.expr(base),
            E::Range { start, end, .. } => {
                for expr in start.iter().chain(end) {
                    self.expr(expr);
                }
            }
            E::Block(block) | E::Loop { body: block, .. } | E::ComptimeFor { body: block, .. } => {
                self.block(block)
            }
            E::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.expr(cond);
                self.block(then_branch);
                if let Some(expr) = else_branch {
                    self.expr(expr);
                }
            }
            E::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            E::For { iter, body, .. } | E::While { cond: iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            E::Break { value, .. } | E::Return(value) => {
                if let Some(expr) = value {
                    self.expr(expr);
                }
            }
            E::Yield(expr) => self.expr(expr),
            E::Assert { cond, message } => {
                self.expr(cond);
                if let Some(message) = message {
                    self.expr(message);
                }
            }
            E::Provide { providers, body } => {
                for p in providers {
                    self.expr(p);
                }
                self.block(body);
            }
            E::FormatString { parts } => {
                for part in parts {
                    if let HirFormatPart::Expr { expr, .. } = part {
                        self.expr(expr);
                    }
                }
            }
            E::When {
                then_branch,
                else_branch,
                ..
            } => {
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.expr(other);
                }
            }
            E::Literal(_) | E::Path { .. } | E::Continue { .. } | E::Error => {}
        }
    }
}
