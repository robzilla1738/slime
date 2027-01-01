//! Local error propagation must terminate the attempt, not the caller.
use super::{BloodCtx, Expr, Pattern, Stmt};
use crate::blood::ast::MatchArm;

impl BloodCtx<'_> {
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
