//! Local error propagation must terminate the attempt, not the caller.
use super::{BloodCtx, Expr, Pattern, Stmt};
use crate::blood::ast::MatchArm;

impl BloodCtx<'_> {
    pub(super) fn visitor_closure(
        &mut self,
        body: &[Stmt],
        inputs: &[String],
        reads: &str,
    ) -> String {
        let error = body
            .iter()
            .find_map(|stmt| {
                let Stmt::Expr(Expr::TryQ(call, _)) = stmt else {
                    return None;
                };
                let Expr::Call { callee, .. } = call.as_ref() else {
                    return None;
                };
                let key = super::safe_ident(&super::intrinsics::path(callee)?);
                self.failures.get(&key).cloned().or_else(|| {
                    let ty = self.lookup_type(&key)?;
                    let (_, error) = ty.rsplit_once(") -> Result<(), ")?;
                    Some(error.strip_suffix('>')?.into())
                })
            })
            .unwrap_or_else(|| "()".into());
        let outer_test = std::mem::replace(&mut self.in_test_body, false);
        let outer_fails = std::mem::replace(&mut self.in_fails_fn, true);
        let outer_ret = self.cur_ret_ty.replace("()".into());
        let block = self.render_inline_block(body);
        self.cur_ret_ty = outer_ret;
        self.in_test_body = outer_test;
        self.in_fails_fn = outer_fails;
        format!(
            "|{}| -> Result<(), {error}> {{ {reads}{block}\nOk(()) }}",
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
                if method == "set" && self.infer_expr_type(owner).as_deref() == Some("Vec<u8>") {
                    self.declare("not_found", "@copy\npub struct NotFound {}");
                    self.declare(
                        "vec_set",
                        "fn _blood_vec_set(mut v: Vec<u8>, at:u64, b:u8) -> Result<(),NotFound> {
    if at >= v.len().to_u64() { return Err(NotFound {}) }
    v[at.to_usize()] = b
    Ok(())
}",
                    );
                    return format!(
                        "_blood_vec_set(mut {}, {}, {})",
                        self.render_expr(owner, None),
                        self.render_expr(&at.2, Some("u64")),
                        self.render_expr(&value.2, Some("u8"))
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
        let element = ty.strip_prefix("Option<")?.strip_suffix('>')?;
        let read = self.render_expr(value, None);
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
        let outer = self.cur_ret_ty.replace(ty.clone());
        let code = self.render_block_with_type(body, Some(&ty));
        self.cur_ret_ty = outer;
        self.in_test_body = test;
        self.in_fails_fn = fails;
        format!(
            "{{ let mut {name} = || -> Result<{ty}, {error}> {{ Ok({{ {code} }}) }}\n{name}() }}"
        )
    }
}
