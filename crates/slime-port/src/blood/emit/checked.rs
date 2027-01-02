//! Checked destructuring tests the constructor once and extracts its bindings.
//! A mismatch must trap even when the surrounding function cannot return unit.
use super::{safe_ident, BloodCtx, Expr, Pattern};
use std::collections::BTreeMap;

fn bindings(pat: &Pattern, out: &mut Vec<String>) {
    match pat {
        Pattern::Ident(name) => out.push(safe_ident(name)),
        Pattern::Tuple(args) | Pattern::Variant { args, .. } => {
            for arg in args {
                bindings(arg, out);
            }
        }
        Pattern::Record { fields, .. } => {
            for (_, p) in fields {
                bindings(p, out);
            }
        }
        Pattern::Wild | Pattern::Lit(..) => (),
        Pattern::Assert(inner) => bindings(inner, out),
    }
}
impl BloodCtx<'_> {
    // A scalar selector can inspect a field repeatedly. Other result
    // types may transfer a payload into the result (including in a tuple).
    pub(super) fn match_subject(&mut self, value: &Expr, result: Option<&str>) -> String {
        if matches!(value, Expr::Field(..) | Expr::Index(..))
            && result.is_some_and(|ty| {
                ty == "bool" || super::is_int_type_name(ty) || super::is_float_type_name(ty)
            })
        {
            self.inspected(value)
        } else {
            self.render_expr(value, None)
        }
    }

    pub(super) fn inspected(&mut self, value: &Expr) -> String {
        let input = self.render_expr(value, None);
        if matches!(value, Expr::Ident(..) | Expr::Index(..) | Expr::Field(..)) {
            if let Some(ty) = self.infer_expr_type(value) {
                if self
                    .aggregates
                    .get(&ty)
                    .is_some_and(|en| !super::derives_copy(&en.attrs))
                {
                    let helper = format!("_blood_inspect_{ty}");
                    self.declare(
                        &helper,
                        &format!("fn {helper}(value:{ty}) -> view {ty} from value {{ value }}"),
                    );
                    return format!("{helper}({input})");
                }
            }
        }
        input
    }
    pub(super) fn checked_binding(&mut self, pat: &Pattern, value: &Expr) {
        let mut vars = Vec::new();
        bindings(pat, &mut vars);
        let input = self.render_expr(value, None);
        let ty = self.infer_expr_type(value);
        let p = self.pattern_at(pat, ty.as_deref());
        if vars.is_empty() {
            self.em.writeln(&format!(
                "assert match {input} {{ {p} => true, _ => false }}"
            ));
            return;
        }
        let mut types = BTreeMap::new();
        self.bind_record_fields(pat, ty.as_deref(), &mut types);
        let unpack = |names: &[String]| {
            if names.len() == 1 {
                names[0].clone()
            } else {
                format!("({})", names.join(", "))
            }
        };
        // An indexed element belongs to its collection. The intermediate
        // Option used for asserting the tag must not move out its payload.
        let mut values = vars.clone();
        if matches!(value, Expr::Index(..)) {
            for name in &mut values {
                let Some(ty) = types.get(name) else { continue };
                if super::is_int_type_name(ty)
                    || super::is_float_type_name(ty)
                    || matches!(ty.as_str(), "bool" | "str")
                    || ty.starts_with('[')
                    || ty.starts_with("view ")
                {
                    continue;
                }
                let helper = format!("_blood_borrow_{}", safe_ident(ty));
                self.declare(
                    &helper,
                    &format!("fn {helper}(value:{ty}) -> view {ty} from value {{ value }}"),
                );
                *name = format!("{helper}({name})");
            }
        }
        let success = unpack(&values);
        for var in &mut vars {
            if let Some(t) = types.get(var) {
                self.bind_local(var, t.clone());
            }
            if self.mut_locals.contains(var) {
                *var = format!("mut {var}");
            }
        }
        let dst = unpack(&vars);
        self.em.writeln(&format!(
            "let {dst} = (match {input} {{ {p} => Some({success}), _ => None }}).unwrap()"
        ));
    }
}
