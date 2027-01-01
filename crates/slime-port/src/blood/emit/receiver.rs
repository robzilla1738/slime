//! Keep private receiver borrows as narrow as the source field operations.
use super::{safe_ident, BloodCtx, Expr, FnDecl, Item, Pattern, Stmt, TypeExpr, View};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone)]
pub(super) struct Projection {
    fields: BTreeSet<String>,
    owner: String,
    dependencies: BTreeSet<String>,
    pub(super) method: bool,
    pub(super) helper: FnDecl,
}

pub(super) fn discover<'a>(items: impl Iterator<Item = &'a Item>) -> BTreeMap<String, Projection> {
    let all = items.collect::<Vec<_>>();
    let mut result = BTreeMap::new();
    // A helper may pass its owner through another private helper.
    // Build leaves first. Recursive and unresolved uses stay whole.
    let mut needed = BTreeSet::new();
    loop {
        let previous = result.len();
        for item in &all {
            let Item::Fn(f) = item else { continue };
            if result.contains_key(&f.name) {
                continue;
            }
            if let Some(projected) = project(&all, f, &result) {
                if f.params
                    .iter()
                    .any(|p| matches!(p.ty, Some(TypeExpr::Slice(_))))
                {
                    needed.insert(f.name.clone());
                }
                result.insert(f.name.clone(), projected);
            }
        }
        if previous == result.len() {
            break;
        }
    }
    let mut work = needed.iter().cloned().collect::<Vec<_>>();
    while let Some(name) = work.pop() {
        for dep in &result[&name].dependencies {
            if needed.insert(dep.clone()) {
                work.push(dep.clone());
            }
        }
    }
    result.retain(|name, _| needed.contains(name));
    result
}

fn project(all: &[&Item], f: &FnDecl, known: &BTreeMap<String, Projection>) -> Option<Projection> {
    let method = f.name.rsplit_once('.');
    let receiver = f.params.first()?;
    if f.is_pub
        || !receiver.is_mut
        || !f.generics.is_empty()
        || !f.origins.is_empty()
        || f.params
            .iter()
            .any(|p| p.name.starts_with("_blood_member_"))
        || (method.is_none() && (f.ret_ty.is_some() || !f.fails.is_empty() || !f.needs.is_empty()))
    {
        return None;
    }
    let owner = super::fmt_type_static(receiver.ty.as_ref()?, &[]);
    let record = all.iter().find_map(|item| match item {
        Item::Struct(st) if st.name == owner => Some(st),
        _ => None,
    })?;
    if method.is_some_and(|(name, _)| name != owner) || record.fields.is_empty() {
        return None;
    }
    let mut helper = f.clone();
    let mut fields = Narrow {
        receiver: &receiver.name,
        method: method.is_some(),
        owner: &owner,
        known,
        fields: BTreeSet::new(),
        dependencies: BTreeSet::new(),
    };
    fields.block(helper.body.as_mut()?)?;
    let Narrow {
        fields,
        dependencies,
        ..
    } = fields;
    if fields.is_empty() || (method.is_none() && fields.len() == record.fields.len()) {
        return None;
    }
    let mut params = Vec::new();
    for field in &fields {
        let mut param = receiver.clone();
        if method.is_none() {
            param.name = member(field)
        }
        param.ty = Some(record.fields.iter().find(|f| f.name == *field)?.ty.clone());
        params.push(param)
    }
    helper.params.splice(..1, params);
    helper.name = format!("_blood_project_{}", safe_ident(&f.name));
    if all
        .iter()
        .any(|item| matches!(item,Item::Fn(other) if other.name==helper.name))
    {
        return None;
    }
    Some(Projection {
        owner,
        fields,
        dependencies,
        helper,
        method: method.is_some(),
    })
}

fn member(name: &str) -> String {
    format!("_blood_member_{}", safe_ident(name))
}

// Require a complete field-use proof. Unhandled syntax, shadowing or
// consuming the aggregate itself all invalidate the projection.
struct Narrow<'a> {
    receiver: &'a str,
    fields: BTreeSet<String>,
    owner: &'a str,
    known: &'a BTreeMap<String, Projection>,
    dependencies: BTreeSet<String>,
    method: bool,
}
impl Narrow<'_> {
    fn binding(&self, p: &Pattern) -> Option<()> {
        match p {
            Pattern::Wild => Some(()),
            Pattern::Ident(n)
                if n != self.receiver
                    && !n.starts_with("_blood_member_")
                    && !self.known.contains_key(n) =>
            {
                Some(())
            }
            Pattern::Tuple(p) | Pattern::Variant { args: p, .. } => {
                p.iter().try_for_each(|p| self.binding(p))
            }
            _ => None,
        }
    }
    fn block(&mut self, body: &mut [Stmt]) -> Option<()> {
        for stmt in body {
            match stmt {
                Stmt::Expr(e) | Stmt::Return(Some(e), _) | Stmt::Fail(e, _) => self.expr(e)?,
                Stmt::Assign { target, value, .. } => {
                    self.expr(target)?;
                    self.expr(value)?;
                }
                Stmt::Let {
                    pat,
                    init,
                    fallback: None,
                    ..
                } => {
                    self.binding(pat)?;
                    self.expr(init)?;
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond)?;
                    self.block(body)?;
                }
                Stmt::Return(None, _) | Stmt::Break(None, _) | Stmt::Continue(_) => (),
                _ => return None,
            }
        }
        Some(())
    }
    fn expr(&mut self, expr: &mut Expr) -> Option<()> {
        match expr {
            Expr::Ident(n, _) if n == self.receiver || n.starts_with("_blood_member_") => {
                return None
            }
            Expr::Field(base, name, _) if matches!(base.as_ref(),Expr::Ident(n,_) if n==self.receiver) =>
            {
                self.fields.insert(name.clone());
                if self.method {
                    if self.fields.len() != 1 {
                        return None;
                    }
                    *expr = base.as_ref().clone();
                } else {
                    *expr = Expr::Ident(member(name), base.line());
                }
            }
            Expr::Block(stmts, _) => self.block(stmts)?,
            Expr::Is(value, pat, _) => {
                self.binding(pat)?;
                self.expr(value)?
            }
            Expr::Call {
                callee, args, line, ..
            } => {
                if !self.method
                    && matches!(args.first(),Some((true,false,Expr::Ident(n,_))) if n==self.receiver)
                {
                    let Expr::Ident(name, _) = callee.as_ref() else {
                        return None;
                    };
                    let dep = self.known.get(name)?;
                    if dep.owner != self.owner || dep.method {
                        return None;
                    }
                    self.dependencies.insert(name.clone());
                    self.fields.extend(dep.fields.iter().cloned());
                    for (_, _, arg) in &mut args[1..] {
                        self.expr(arg)?;
                    }
                    *callee = Box::new(Expr::Ident(dep.helper.name.clone(), *line));
                    args.splice(
                        ..1,
                        dep.fields
                            .iter()
                            .map(|field| (true, false, Expr::Ident(member(field), *line))),
                    );
                    return Some(());
                }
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
    pub(super) fn projected_call(
        &mut self,
        callee: &Expr,
        inputs: &[(bool, bool, Expr)],
        args: &[String],
    ) -> Option<String> {
        // Never duplicate a computed receiver. An indexed place or call
        // therefore uses the original function with its original signature.
        if let (Expr::Ident(name, _), Some((true, false, Expr::Ident(_, _)))) =
            (callee, inputs.first())
        {
            let project = self.projections.get(name)?;
            if project.method || self.lookup_type(name).is_some() {
                return None;
            }
            let root = args.first()?.strip_prefix("mut ")?;
            let params = project
                .fields
                .iter()
                .map(|f| format!("mut {root}.{}", safe_ident(f)))
                .chain(args.iter().skip(1).cloned())
                .collect::<Vec<_>>();
            return Some(format!("{}({})", project.helper.name, params.join(", ")));
        }
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        let ty = self.infer_expr_type(owner)?;
        let project = self.projections.get(&format!("{ty}.{method}"))?;
        let name = project.helper.name.clone();
        let field = safe_ident(project.fields.first()?);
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
