//! Track receivers and places that need mutable bindings before emitting the body.
use super::{safe_ident, BTreeSet, BloodCtx, Expr, Stmt};
impl BloodCtx<'_> {
    pub(super) fn collect_mut_locals(&self, stmts: &[Stmt]) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for st in stmts {
            self.scan_stmt_mut(st, &mut out);
        }
        out
    }

    fn scan_stmt_mut(&self, stmt: &Stmt, out: &mut BTreeSet<String>) {
        match stmt {
            Stmt::Assign { target, value, .. } => {
                if let Expr::Index(base, ..) = target {
                    if let Expr::Field(owner, field, _) = base.as_ref() {
                        if let Expr::Ident(name, _) = owner.as_ref() {
                            out.insert(format!("{}.{}", safe_ident(name), field));
                        }
                    }
                }
                if let Some(root) = place_root_ident(target) {
                    out.insert(safe_ident(&root));
                }
                self.scan_expr_mut(value, out);
            }
            Stmt::Let { init, fallback, .. } => {
                self.scan_expr_mut(init, out);
                if let Some(alternate) = fallback {
                    for s in alternate {
                        self.scan_stmt_mut(s, out);
                    }
                }
            }
            Stmt::Return(Some(init), _) | Stmt::Fail(init, _) | Stmt::Expr(init) => {
                self.scan_expr_mut(init, out);
            }
            Stmt::Defer(e, _) | Stmt::ErrDefer(e, _) => self.scan_expr_mut(e, out),
            Stmt::Assert(c, m, _) => {
                self.scan_expr_mut(c, out);
                if let Some(msg) = m {
                    self.scan_expr_mut(msg, out);
                }
            }
            Stmt::For {
                iter,
                is_mut,
                body,
                exhausted,
                ..
            } => {
                if let Some(tail) = exhausted {
                    for s in tail {
                        self.scan_stmt_mut(s, out);
                    }
                }
                if *is_mut {
                    if let Some(root) = place_root_ident(iter) {
                        out.insert(safe_ident(&root));
                    }
                }
                self.scan_expr_mut(iter, out);
                for s in body {
                    self.scan_stmt_mut(s, out);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.scan_expr_mut(cond, out);
                for s in body {
                    self.scan_stmt_mut(s, out);
                }
            }
            Stmt::Break(Some(value), _) => self.scan_expr_mut(value, out),
            Stmt::Return(None, _) | Stmt::Break(None, _) | Stmt::Continue(_) => {}
        }
    }

    pub(super) fn mutated_bindings<'a>(
        &self,
        expr: &Expr,
        names: impl Iterator<Item = &'a String>,
    ) -> Vec<String> {
        let mut writes = BTreeSet::new();
        self.scan_expr_mut(expr, &mut writes);
        names.filter(|id| writes.contains(*id)).cloned().collect()
    }

    pub(super) fn render_arm(
        &mut self,
        body: &Expr,
        expected: Option<&str>,
        bindings: &[String],
    ) -> String {
        if bindings.is_empty() {
            return self.render_expr(body, expected);
        }
        let reads = self.read_params.clone();
        let mut prologue = String::new();
        for id in bindings {
            self.read_params.remove(id);
            prologue.push_str(&format!("let mut {id} = {id}\n"));
        }
        let value = self.render_expr(body, expected);
        self.read_params = reads;
        format!("{{ {prologue}{value} }}")
    }

    fn scan_expr_mut(&self, expr: &Expr, out: &mut BTreeSet<String>) {
        match expr {
            Expr::Call { callee, args, .. } => {
                if let Expr::Field(base, meth, _) = callee.as_ref() {
                    if self.mutable_methods.contains(meth)
                        || matches!(
                            meth.as_str(),
                            "fill"
                                | "resize_u8"
                                | "reserve_u8"
                                | "slice_mut"
                                | "slice_u8_mut"
                                | "push_str"
                                | "copy_from_slice"
                                | "copy_within"
                                | "write_spare"
                                | "write_spare_u8"
                                | "write_zeroed_u8"
                                | "sort_u32"
                                | "sort_by"
                                | "sort"
                                | "sort_unstable"
                                | "shuffle"
                                | "range_u64"
                                | "range_i64"
                                | "update"
                                | "pick"
                                | "show"
                                | "uint_span"
                                | "bool"
                                | "below"
                                | "push"
                                | "pop"
                                | "consume"
                                | "try_pop"
                                | "push_hex_decoded"
                                | "push_u16_be"
                                | "push_u24_be"
                                | "push_u32_be"
                                | "push_u64_be"
                                | "truncate"
                                | "clear"
                                | "insert"
                                | "append_copy"
                                | "insert_copy"
                                | "remove_copy"
                                | "push_u64"
                                | "push_i64"
                                | "push_hex"
                                | "remove"
                                | "swap"
                                | "reverse"
                                | "swap_remove"
                                | "view_of_mut"
                                | "next"
                                | "unit"
                                | "push_scalar"
                                | "push_byte"
                                | "push_bytes"
                                | "skip_value"
                                | "read_str"
                                | "read_str_raw"
                                | "read_raw"
                                | "read_i64"
                                | "read_f64"
                                | "read_str_bytes"
                                | "read_null"
                                | "enter_object"
                                | "enter_array"
                                | "next_field_key"
                                | "next_elem_kind"
                                | "push_u16_le"
                                | "push_u32_le"
                                | "put_u16_le"
                                | "put_u32_le"
                                | "put_u64_le"
                                | "push_u64_le"
                                | "put_u16_be"
                                | "put_u32_be"
                                | "put_u64_be"
                                | "append_move"
                                | "reserve"
                                | "resize"
                                | "set"
                        )
                    {
                        if let Some(root) = place_root_ident(base) {
                            out.insert(safe_ident(&root));
                        }
                    }
                    self.scan_expr_mut(base, out);
                } else {
                    self.scan_expr_mut(callee, out);
                }
                for (is_mut, _, a) in args {
                    if *is_mut {
                        if let Some(root) = place_root_ident(a) {
                            out.insert(safe_ident(&root));
                        }
                    }
                    self.scan_expr_mut(a, out);
                }
            }
            Expr::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                self.scan_expr_mut(cond, out);
                for s in then_body {
                    self.scan_stmt_mut(s, out);
                }
                if let Some(el) = else_body {
                    self.scan_expr_mut(el, out);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.scan_expr_mut(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.scan_expr_mut(g, out);
                    }
                    self.scan_expr_mut(&arm.body, out);
                }
            }
            Expr::Catch(scrutinee, arms, _) => {
                self.scan_attempt_takes(scrutinee, out);
                self.scan_expr_mut(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.scan_expr_mut(g, out);
                    }
                    self.scan_expr_mut(&arm.body, out);
                }
            }
            Expr::Block(stmts, _)
            | Expr::Closure { body: stmts, .. }
            | Expr::Provide { body: stmts, .. }
            | Expr::SpecialBlock { body: stmts, .. } => {
                for s in stmts {
                    self.scan_stmt_mut(s, out);
                }
            }
            Expr::Comprehension(value, name, input, _) => {
                self.scan_expr_mut(input, out);
                let mut writes = BTreeSet::new();
                self.scan_expr_mut(value, &mut writes);
                writes.remove(&safe_ident(name));
                out.extend(writes);
            }
            Expr::Binary(_, l, r, _) | Expr::Index(l, r, _) | Expr::Repeat(l, r, _) => {
                self.scan_expr_mut(l, out);
                self.scan_expr_mut(r, out);
            }
            Expr::Unary(_, e, _)
            | Expr::CheckedError(e, _)
            | Expr::TryQ(e, _)
            | Expr::Field(e, _, _)
            | Expr::Is(e, _, _)
            | Expr::Paren(e, _) => {
                self.scan_expr_mut(e, out);
            }
            Expr::Tuple(elems, _) | Expr::Array(elems, _) => {
                for e in elems {
                    self.scan_expr_mut(e, out);
                }
            }
            Expr::Format(parts, ..) => {
                for (_, expr) in parts {
                    self.scan_expr_mut(expr, out)
                }
            }
            Expr::DotVariant {
                args: Some(elems), ..
            } => {
                for e in elems {
                    self.scan_expr_mut(e, out);
                }
            }
            Expr::OpenRange(lo, hi, _) => {
                if let Some(value) = lo {
                    self.scan_expr_mut(value, out);
                }
                if let Some(value) = hi {
                    self.scan_expr_mut(value, out);
                }
            }
            Expr::StructLit { fields, base, .. } => {
                if let Some(base) = base {
                    self.scan_expr_mut(base, out);
                }
                for (_, e) in fields {
                    self.scan_expr_mut(e, out);
                }
            }
            _ => {}
        }
    }
}

fn place_root_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Field(base, _, _) | Expr::Index(base, _, _) => place_root_ident(base),
        _ => None,
    }
}

impl BloodCtx<'_> {
    fn scan_attempt_takes(&self, expr: &Expr, out: &mut BTreeSet<String>) {
        match expr {
            Expr::Call { callee, args, .. } => {
                self.scan_attempt_takes(callee, out);
                for (_, is_take, arg) in args {
                    if *is_take {
                        if let Expr::Ident(name, _) = arg {
                            out.insert(safe_ident(name));
                        }
                    }
                    self.scan_attempt_takes(arg, out);
                }
            }
            Expr::Block(stmts, _) | Expr::Closure { body: stmts, .. } => {
                for stmt in stmts {
                    match stmt {
                        Stmt::Let { init: e, .. }
                        | Stmt::Assign { value: e, .. }
                        | Stmt::Expr(e)
                        | Stmt::Return(Some(e), _)
                        | Stmt::Fail(e, _) => self.scan_attempt_takes(e, out),
                        Stmt::For { iter, body, .. } => {
                            self.scan_attempt_takes(iter, out);
                            for s in body {
                                if let Stmt::Expr(e) = s {
                                    self.scan_attempt_takes(e, out);
                                }
                            }
                        }
                        Stmt::While { cond, body, .. } => {
                            self.scan_attempt_takes(cond, out);
                            for s in body {
                                if let Stmt::Expr(e) = s {
                                    self.scan_attempt_takes(e, out);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Expr::TryQ(e, _) | Expr::Paren(e, _) | Expr::Unary(_, e, _) | Expr::Field(e, _, _) => {
                self.scan_attempt_takes(e, out);
            }
            Expr::If { cond, then_body, else_body, .. } => {
                self.scan_attempt_takes(cond, out);
                for s in then_body {
                    if let Stmt::Let { init: e, .. } | Stmt::Expr(e) = s {
                        self.scan_attempt_takes(e, out);
                    }
                }
                if let Some(el) = else_body {
                    self.scan_attempt_takes(el, out);
                }
            }
            Expr::Match { scrutinee, arms, .. } | Expr::Catch(scrutinee, arms, _) => {
                self.scan_attempt_takes(scrutinee, out);
                for arm in arms {
                    self.scan_attempt_takes(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}
