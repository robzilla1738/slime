//! Keep private receiver borrows as narrow as the source field operations.
use super::{safe_ident, BloodCtx, Expr, FnDecl, Item, Stmt, TypeExpr, View};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(super) struct Projection {
    field: String,
    pub(super) helper: FnDecl,
}

pub(super) fn discover<'a>(items: impl Iterator<Item = &'a Item>) -> BTreeMap<String, Projection> {
    let all = items.collect::<Vec<_>>();
    let mut result = BTreeMap::new();
    for item in &all {
        if let Item::Fn(f) = item {
            if let Some(projected) = project(&all, f) {
                result.insert(f.name.clone(), projected);
            }
        }
    }
    result
}

fn project(all: &[&Item], f: &FnDecl) -> Option<Projection> {
    let (owner, method) = f.name.rsplit_once('.')?;
    let receiver = f.params.first()?;
    if f.is_pub
        || !receiver.is_mut
        || !f.generics.is_empty()
        || !f.origins.is_empty()
        || !f
            .params
            .iter()
            .any(|p| matches!(p.ty, Some(TypeExpr::Slice(_))))
        || super::fmt_type_static(receiver.ty.as_ref()?, &[]) != owner
    {
        return None;
    }
    let mut helper = f.clone();
    let mut fields = Narrow {
        receiver: &receiver.name,
        field: None,
    };
    fields.block(helper.body.as_mut()?)?;
    let field = fields.field?;
    let ty = all.iter().find_map(|item| {
        let Item::Struct(st) = item else { return None };
        if st.name != owner {
            return None;
        }
        st.fields
            .iter()
            .find(|f| f.name == field)
            .map(|f| f.ty.clone())
    })?;
    helper.name = format!(
        "_blood_project_{}_{}",
        safe_ident(owner),
        safe_ident(method)
    );
    if all
        .iter()
        .any(|item| matches!(item,Item::Fn(other) if other.name==helper.name))
    {
        return None;
    }
    helper.params[0].ty = Some(ty);
    Some(Projection { field, helper })
}

// Only rewrite bodies where every use is a projection of the same field.
// Introducing a new binding or passing the whole object aborts the rewrite.
struct Narrow<'a> {
    receiver: &'a str,
    field: Option<String>,
}
impl Narrow<'_> {
    fn block(&mut self, body: &mut [Stmt]) -> Option<()> {
        for stmt in body {
            match stmt {
                Stmt::Expr(e) | Stmt::Return(Some(e), _) | Stmt::Fail(e, _) => self.expr(e)?,
                Stmt::Assign { target, value, .. } => {
                    self.expr(target)?;
                    self.expr(value)?;
                }
                Stmt::Return(None, _) => (),
                _ => return None,
            }
        }
        Some(())
    }
    fn expr(&mut self, expr: &mut Expr) -> Option<()> {
        match expr {
            Expr::Ident(n, _) if n == self.receiver => return None,
            Expr::Field(base, name, _) if matches!(base.as_ref(),Expr::Ident(n,_) if n==self.receiver) =>
            {
                if self.field.as_ref().is_some_and(|existing| existing != name) {
                    return None;
                }
                self.field = Some(name.clone());
                *expr = base.as_ref().clone();
            }
            Expr::Block(stmts, _) => self.block(stmts)?,
            Expr::Call { callee, args, .. } => {
                self.expr(callee)?;
                for (_, _, arg) in args {
                    self.expr(arg)?;
                }
            }
            Expr::Index(a, b, _) | Expr::Binary(_, a, b, _) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            Expr::Field(owner, ..)
            | Expr::TryQ(owner, _)
            | Expr::Paren(owner, _)
            | Expr::Unary(_, owner, _) => self.expr(owner)?,
            Expr::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                self.expr(cond)?;
                self.block(then_body)?;
                if let Some(e) = else_body {
                    self.expr(e)?;
                }
            }
            Expr::Ident(..)
            | Expr::Int(..)
            | Expr::Float(..)
            | Expr::Bool(..)
            | Expr::Str(..)
            | Expr::Char(..) => (),
            _ => return None,
        }
        Some(())
    }
}

impl BloodCtx<'_> {
    pub(super) fn projected_call(&mut self, callee: &Expr, args: &[String]) -> Option<String> {
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        let ty = self.infer_expr_type(owner)?;
        let project = self.projections.get(&format!("{ty}.{method}"))?;
        let name = project.helper.name.clone();
        let field = safe_ident(&project.field);
        let instance = self.render_expr(owner, None);
        Some(format!(
            "{name}(mut {instance}.{field}, {})",
            args.join(", ")
        ))
    }

    // A view of a receiver's whole vector has no computed endpoints or
    // observable evaluation. Blood requires this storage to remain stable
    // until last use. Reborrow at use sites around sibling-field writes.
    pub(super) fn bind_receiver_view(&mut self, id: &str, init: &Expr) -> bool {
        let Expr::Call { callee, args, .. } = init else {
            return false;
        };
        let Expr::Field(owner, method, _) = callee.as_ref() else {
            return false;
        };
        let Expr::Field(base, ..) = owner.as_ref() else {
            return false;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return false;
        };
        if method != "view_of"
            || !args.is_empty()
            || self.mut_locals.contains(id)
            || !matches!(self.view_aliases.get(&safe_ident(name)), Some(View::Alias(s)) if s=="self")
            || !self
                .infer_expr_type(owner)
                .is_some_and(|ty| ty.starts_with("Vec<"))
        {
            return false;
        }
        let Some(ty) = self.infer_expr_type(init) else {
            return false;
        };
        let value = self.render_expr(init, None);
        self.bind_local(id, ty);
        self.view_aliases.insert(id.into(), View::Alias(value));
        true
    }
}
