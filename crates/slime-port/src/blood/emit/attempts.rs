//! Local error propagation must terminate the attempt, not the caller.
use super::{BloodCtx, Expr, FnDecl, Item, Pattern, Stmt, TypeExpr};
use crate::blood::ast::MatchArm;
use std::collections::BTreeMap;

// Blood permits an @inline block to fail out of its caller. A Slime
// closure only returns locally. Pass the caller's concrete failure type
// through a private specialization, keeping ordinary calls unchanged.
#[derive(Default)]
pub(super) struct Visitors {
    templates: BTreeMap<String, FnDecl>,
    pending: BTreeMap<String, FnDecl>,
    active: Option<(String, String)>,
}

impl Visitors {
    pub(super) fn discover<'a>(items: impl Iterator<Item = &'a Item>) -> Self {
        let mut found = Self::default();
        for item in items {
            let Item::Fn(f) = item else { continue };
            if f.name.contains('.')
                || !super::has_attr(&f.attrs, "inline")
                || f.body.is_none()
                || f.fails.is_empty()
                || !f.generics.is_empty()
            {
                continue;
            }
            if matches!(f.params.last().and_then(|p|p.ty.as_ref()),Some(TypeExpr::Callback(_,ret)) if **ret==TypeExpr::Unit)
            {
                found.templates.insert(f.name.clone(), f.clone());
            }
        }
        found
    }
}

impl BloodCtx<'_> {
    pub(super) fn inline_visitor(&mut self, call: &Expr) -> Option<String> {
        let Expr::Call {
            callee,
            args,
            type_args,
            line,
        } = call
        else {
            return None;
        };
        let Expr::Ident(name, _) = callee.as_ref() else {
            return None;
        };
        if !matches!(args.last(), Some((false, false, Expr::Closure { .. })))
            || self.lookup_type(name).is_some()
        {
            return None;
        }
        let target = self.visitors.templates.get(name)?;
        let error = self.current_failure.as_ref()?;
        let id = format!("_blood_visit_{}_{}", super::safe_ident(name), error);
        if self.own.contains(&id) || args.len() != target.params.len() {
            return None;
        }
        if !self.fn_param_types.contains_key(&id) {
            let mut specialized = target.clone();
            let errors = self
                .error_union
                .as_ref()
                .map_or_else(|| vec![error.clone()], |(_, errors)| errors.clone());
            if !target
                .fails
                .iter()
                .all(|err| errors.contains(&super::leaf_error_type(err)))
            {
                return None;
            }
            let Some(TypeExpr::Callback(_, ret)) = specialized.params.last_mut()?.ty.as_mut()
            else {
                return None;
            };
            **ret = TypeExpr::Path {
                segments: vec!["Result".into()],
                args: vec![
                    TypeExpr::Unit,
                    TypeExpr::Path {
                        segments: vec![error.clone()],
                        args: vec![],
                    },
                ],
            };
            specialized.is_pub = false;
            specialized.fails = errors;
            specialized.name = id.clone();
            self.index_item(&Item::Fn(specialized.clone()), None);
            self.visitors.pending.insert(id.clone(), specialized);
        }
        Some(self.render_call(&Expr::Ident(id, *line), type_args, args, *line))
    }

    // A specialized block can itself invoke another inline visitor.
    // Signatures are indexed before rendering so recursion terminates.
    pub(super) fn emit_visitors(&mut self) {
        while let Some((id, f)) = self.visitors.pending.pop_first() {
            self.visitors.active = f
                .params
                .last()
                .zip(self.fn_param_types[&id].last())
                .map(|(p, ty)| (super::safe_ident(&p.name), ty.clone()));
            self.emit_definition(&f, None);
            self.visitors.active = None;
        }
    }

    pub(super) fn forwarding_failure(&self, callee: &Expr) -> bool {
        let (Expr::Ident(name, _), Some((callback, ty))) = (callee, &self.visitors.active) else {
            return false;
        };
        *callback == super::safe_ident(name) && self.lookup_type(callback).as_ref() == Some(ty)
    }

    pub(super) fn infer_closure_error(&self, stmts: &[Stmt]) -> Option<String> {
        for stmt in stmts {
            if let Some(err) = self.infer_stmt_error(stmt) {
                return Some(err);
            }
        }
        None
    }

    fn infer_stmt_error(&self, stmt: &Stmt) -> Option<String> {
        match stmt {
            Stmt::Fail(expr, _) => self.infer_expr_type(expr),
            Stmt::Expr(expr)
            | Stmt::Return(Some(expr), _)
            | Stmt::Assign { value: expr, .. }
            | Stmt::Let { init: expr, .. } => self.infer_expr_error(expr),
            Stmt::For { body, .. } | Stmt::While { body, .. } => {
                self.infer_closure_error(body)
            }
            _ => None,
        }
    }

    fn infer_expr_error(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::TryQ(call, _) => {
                let Expr::Call { callee, .. } = call.as_ref() else {
                    return None;
                };
                if let Expr::Field(recv, method, _) = callee.as_ref() {
                    if let Some(ty) = self.infer_expr_type(recv) {
                        let key = super::safe_ident(&format!("{ty}.{method}"));
                        if let Some(err) = self.failures.get(&key) {
                            return Some(err.clone());
                        }
                    }
                }
                let key = super::safe_ident(&super::intrinsics::path(callee)?);
                self.failures.get(&key).cloned().or_else(|| {
                    let ty = self.lookup_type(&key)?;
                    let (_, rest) = ty.rsplit_once(") -> Result<")?;
                    let (_, error) = rest.rsplit_once(", ")?;
                    Some(error.strip_suffix('>')?.into())
                })
            }
            Expr::Call { args, .. } => args.iter().find_map(|(_, _, a)| self.infer_expr_error(a)),
            Expr::Closure { body, .. } => self.infer_closure_error(body),
            Expr::Match { arms, .. } => arms.iter().find_map(|a| self.infer_expr_error(&a.body)),
            Expr::Block(stmts, _) => self.infer_closure_error(stmts),
            Expr::If { cond, then_body, else_body, .. } => self
                .infer_expr_error(cond)
                .or_else(|| self.infer_closure_error(then_body))
                .or_else(|| else_body.as_deref().and_then(|e| self.infer_expr_error(e))),
            _ => None,
        }
    }

    pub(super) fn visitor_closure(
        &mut self,
        body: &[Stmt],
        inputs: &[String],
        reads: &str,
        expected: Option<&str>,
    ) -> String {
        let ret_ty = expected
            .and_then(|ty| ty.rsplit_once(") -> Result<"))
            .and_then(|(_, rest)| rest.strip_suffix('>'))
            .and_then(|inner| super::type_components(inner).next())
            .unwrap_or("()");
        let forwarded = self.current_failure.as_ref().filter(|error| {
            expected.is_some_and(|ty| ty.ends_with(&format!(", {error}>")))
        });
        let error = forwarded
            .cloned()
            .or_else(|| self.infer_closure_error(body))
            .unwrap_or_else(|| "()".into());
        let outer_test = std::mem::replace(&mut self.in_test_body, false);
        let outer_fails = std::mem::replace(&mut self.in_fails_fn, true);
        let outer_err = if error != "()" {
            self.current_failure.replace(error.clone())
        } else {
            self.current_failure.clone()
        };
        let outer_ret = self.cur_ret_ty.replace(ret_ty.into());
        let block = self.render_inline_block(body);
        self.cur_ret_ty = outer_ret;
        self.current_failure = outer_err;
        self.in_test_body = outer_test;
        self.in_fails_fn = outer_fails;
        let tail_propagates = ret_ty == "()"
            && error != "()"
            && body.len() == 1
            && matches!(&body[0], Stmt::Expr(e) if self.propagates_visitor_failure(e));
        let tail = if ret_ty == "()" && !tail_propagates {
            "\nOk(())"
        } else {
            ""
        };
        format!(
            "|{}| -> Result<{ret_ty}, {error}> {{ {reads}{block}{tail} }}",
            inputs.join(", ")
        )
    }

    // Vec.set is fallible, whereas Bytes.set is an infallible store.
    // Both receivers lower to a Vec so preserve the propagation context.
    pub(super) fn fallible_expr(&mut self, inner: &Expr) -> String {
        if let Expr::Call { callee, args, .. } = inner {
            if let Expr::Field(receiver, method, _) = callee.as_ref() {
                if matches!(
                    method.as_str(),
                    "checked_add" | "checked_sub" | "checked_mul" | "checked_neg"
                ) && self
                    .infer_expr_type(receiver)
                    .as_deref()
                    .is_some_and(super::is_int_type_name)
                {
                    self.standard_error("std.Overflow");
                    self.declare(
                        "checked_arithmetic",
                        "fn _blood_checked<T>(take x: Option<T>) -> Result<T, Overflow> {
    match x { .Some(value) => Ok(value), .None => Err(Overflow {}) }
}",
                    );
                    return format!("_blood_checked({})", self.render_expr(inner, None));
                }
            }
            if let (Expr::Field(owner, method, _), [at, value]) = (callee.as_ref(), args.as_slice())
            {
                if method == "set" {
                    let Some(ty) = self.infer_expr_type(owner) else {
                        return self.render_expr(inner, None);
                    };
                    let Some(elem) = ty.strip_prefix("Vec<").and_then(|ty| ty.strip_suffix('>'))
                    else {
                        return self.render_expr(inner, None);
                    };
                    self.declare("not_found", "@copy\npub struct NotFound {}");
                    self.declare(
                        "vec_set",
                        "fn _blood_vec_set<T>(mut v: Vec<T>, at:u64, take b:T) -> Result<(),NotFound> {
    if at >= v.len().to_u64() { return Err(NotFound {}) }
    v[at.to_usize()] = b
    Ok(())
}",
                    );
                    return format!(
                        "_blood_vec_set(mut {}, {}, {})",
                        self.render_expr(owner, None),
                        self.render_expr(&at.2, Some("u64")),
                        self.render_expr(&value.2, Some(elem))
                    );
                }
            }
        }
        self.render_expr(inner, None)
    }

    pub(super) fn optional_fallback(&mut self, value: &Expr, arms: &[MatchArm]) -> Option<String> {
        let [MatchArm {
            pat: Pattern::Wild,
            body,
            guard: None,
        }] = arms
        else {
            return None;
        };
        let ty = self.infer_expr_type(value)?;
        let element = if ty == "_BloodOptionalText" {
            "str"
        } else {
            ty.strip_prefix("Option<")?.strip_suffix('>')?
        };
        let read = self.render_expr(value, None);
        let read = if ty == "_BloodOptionalText" {
            format!("{read}.view()")
        } else {
            read
        };
        let missing = self.render_expr(body, Some(element));
        Some(format!(
            "match {read} {{ Some(_blood_value) => _blood_value, None => {missing} }}"
        ))
    }

    pub(super) fn attempt(&mut self, body: &[Stmt], error: &str, expected: Option<&str>) -> String {
        let ty = expected
            .map(str::to_owned)
            .or_else(|| match body.last() {
                Some(Stmt::Expr(value)) => self.infer_expr_type(value),
                _ => None,
            })
            .unwrap_or_else(|| "()".into());
        let mut name = "_blood_try".to_string();
        while self.lookup_type(&name).is_some() {
            name.push('_');
        }
        let test = std::mem::replace(&mut self.in_test_body, false);
        let fails = std::mem::replace(&mut self.in_fails_fn, true);
        let outer_err = self.current_failure.replace(error.to_owned());
        let outer_attempt = std::mem::replace(&mut self.in_attempt, true);
        let outer = self.cur_ret_ty.replace(ty.clone());
        let code = self.render_block_with_type(body, Some(&ty));
        self.cur_ret_ty = outer;
        self.in_attempt = outer_attempt;
        self.current_failure = outer_err;
        self.in_test_body = test;
        self.in_fails_fn = fails;
        format!(
            "{{ let mut {name} = || -> Result<{ty}, {error}> {{ Ok({{ {code} }}) }}\n{name}() }}"
        )
    }
}
