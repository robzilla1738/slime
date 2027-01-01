//! A source conditional may select either a fresh owner or an existing
//! read loan. Keep ownership only on the fresh path and select a view
//! tied to both sources. Each condition and each chosen arm runs once.
use super::{safe_ident, BloodCtx, Expr, Pattern, Stmt};

fn choice(expr: &Expr) -> Option<(&Expr, &Expr, &Expr)> {
    let Expr::If {
        cond,
        then_body,
        else_body: Some(other),
        ..
    } = expr
    else {
        return None;
    };
    let [Stmt::Expr(first)] = then_body.as_slice() else {
        return None;
    };
    let other = if let Expr::Block(body, _) = other.as_ref() {
        let [Stmt::Expr(second)] = body.as_slice() else {
            return None;
        };
        second
    } else {
        other.as_ref()
    };
    Some((cond, first, other))
}

impl BloodCtx<'_> {
    fn loan_in_choice(&self, expr: &Expr) -> Option<String> {
        if let Expr::Ident(name, _) = expr {
            let id = safe_ident(name);
            if self.read_params.contains(&id) && self.lookup_type(&id).as_deref() == Some("BigInt")
            {
                return Some(id);
            }
        }
        let (_, first, second) = choice(expr)?;
        self.loan_in_choice(first)
            .or_else(|| self.loan_in_choice(second))
    }

    fn owned_arm(&mut self, borrowed: &str, expr: &Expr) -> String {
        if let Some((cond, first, second)) = choice(expr) {
            let predicate = self.render_expr(cond, Some("bool"));
            let yes = self.owned_arm(borrowed, first);
            let no = self.owned_arm(borrowed, second);
            format!("if {predicate} {{ {yes} }} else {{ {no} }}")
        } else if matches!(expr,Expr::Ident(name,_) if safe_ident(name)==borrowed) {
            "None".into()
        } else {
            format!("Some({})", self.render_expr(expr, Some("BigInt")))
        }
    }

    pub(super) fn emit_conditional_loan(&mut self, stmt: &Stmt) -> bool {
        let Stmt::Let {
            pat: Pattern::Ident(name),
            init: expr @ Expr::If { .. },
            fallback: None,
            line,
            ..
        } = stmt
        else {
            return false;
        };
        let Some(source) = self.loan_in_choice(expr) else {
            return false;
        };
        let id = safe_ident(name);
        if self.mut_locals.contains(&id) {
            return false;
        }
        self.declare("choose_bigint","fn _blood_read_integer(value: view BigInt) -> view BigInt from value { value }
fn _blood_select_integer(owned: Option<BigInt>, fallback: view BigInt) -> view BigInt from owned, fallback {
    match owned.as_view() {
        Some(value) => value,
        None => _blood_read_integer(fallback),
    }
}");
        self.em.flush_comments_before(*line);
        let init = self.owned_arm(&source, expr);
        let storage = format!("_blood_choice_{id}_{line}");
        self.em
            .writeln(&format!("let {storage}: Option<BigInt> = {init}"));
        self.em.writeln(&format!(
            "let {id} = _blood_select_integer({storage}, {source})"
        ));
        self.bind_local(&id, "BigInt".into());
        self.read_params.insert(id);
        true
    }
}
