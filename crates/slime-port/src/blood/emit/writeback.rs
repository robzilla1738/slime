//! Slime records can hold shared slices only. Keep a private cursor's
//! exclusive range at its binding site, passing it alongside the scalar
//! state. For a one-field sink the range itself implements the writer.
use super::{
    intrinsics::path, safe_ident, BTreeMap, BTreeSet, BloodCtx, Expr, FnDecl, Item, Stmt, TypeExpr,
    View,
};

#[derive(Default)]
pub(super) struct Writeback {
    field: String,
    ty: String,
    sinks: BTreeSet<String>,
    constructors: BTreeMap<String, usize>,
}

impl Writeback {
    pub(super) fn sink_type(&self, tr: &str) -> Option<&str> {
        self.sinks.contains(tr).then_some(&self.ty)
    }
    pub(super) fn detached(&self) -> bool {
        !self.constructors.is_empty()
    }
    pub(super) fn omits(&self, field: &str) -> bool {
        self.detached() && self.field == field
    }
}

impl BloodCtx<'_> {
    fn writes(&self, f: &FnDecl, owner: &str, field: &str) -> bool {
        let Some(p) = f.params.first() else {
            return false;
        };
        p.is_mut
            && p.ty.as_ref().is_some_and(|ty| self.fmt_type(ty) == owner)
            && f.body.as_ref().is_some_and(|body| {
                self.collect_mut_locals(body).contains(&format!(
                    "{}.{}",
                    safe_ident(&p.name),
                    field
                ))
            })
    }

    pub(super) fn index_writeback<'a>(&mut self, items: impl Iterator<Item = &'a Item> + Clone) {
        for item in items.clone() {
            let Item::Struct(st) = item else { continue };
            if st.is_pub || !st.generics.is_empty() {
                continue;
            }
            let mut fields = st
                .fields
                .iter()
                .filter(|f| matches!(f.ty, TypeExpr::Slice(_)));
            let Some(f) = fields.next() else { continue };
            if fields.next().is_some() {
                continue;
            }
            let owner = safe_ident(&st.name);
            let mut plan = Writeback {
                field: f.name.clone(),
                ty: self.fmt_type(&f.ty),
                ..Default::default()
            };
            if st.fields.len() == 1 {
                for declaration in items.clone() {
                    let Item::Impl(d) = declaration else { continue };
                    if self.fmt_type(&d.target) == owner
                        && d.methods.iter().any(|m| self.writes(m, &owner, &f.name))
                    {
                        if let Some(tr) = &d.trait_name {
                            plan.sinks.insert(tr.clone());
                        }
                    }
                }
                if plan.sinks.is_empty() {
                    continue;
                }
            } else {
                let mut written = false;
                for declaration in items.clone() {
                    let Item::Fn(m) = declaration else { continue };
                    if !m.name.starts_with(&format!("{}.", st.name)) {
                        continue;
                    }
                    written |= self.writes(m, &owner, &f.name);
                    if !m
                        .ret_ty
                        .as_ref()
                        .is_some_and(|ty| self.fmt_type(ty) == owner)
                    {
                        continue;
                    }
                    let Some(Stmt::Expr(Expr::StructLit { fields, .. })) =
                        m.body.as_ref().and_then(|body| body.last())
                    else {
                        continue;
                    };
                    let Some((_, Expr::Ident(arg, _))) =
                        fields.iter().find(|(name, _)| name == &f.name)
                    else {
                        continue;
                    };
                    if let Some(position) = m.params.iter().position(|p| p.is_mut && p.name == *arg)
                    {
                        plan.constructors.insert(m.name.clone(), position);
                    }
                }
                if !written || !plan.detached() {
                    continue;
                }
            }
            self.writeback.insert(owner, plan);
        }
    }

    pub(super) fn cursor_arg(
        &self,
        owner: Option<&str>,
        receiver: Option<&str>,
        params: &mut Vec<String>,
        forward: &mut Vec<String>,
    ) -> Option<(String, View)> {
        let plan = self.writeback.get(owner?)?;
        let key = format!("{}.{}", receiver?, plan.field);
        if plan.detached() {
            params.push(format!("mut _blood_storage: {}", plan.ty));
            forward.push("mut _blood_storage".into());
            Some((key, View::Alias("_blood_storage".into())))
        } else if self.writing_sink {
            Some((key, View::Alias("self".into())))
        } else {
            None
        }
    }

    pub(super) fn cursor_init(&mut self, name: &str, init: &Expr) -> bool {
        if self.writeback.is_empty() {
            return false;
        }
        match init {
            Expr::StructLit { path, fields, .. } => {
                let Some(plan) = self.writeback.get(&safe_ident(&path.join("."))) else {
                    return false;
                };
                let [(field, value)] = fields.as_slice() else {
                    return false;
                };
                if field != &plan.field || plan.sinks.is_empty() {
                    return false;
                }
                if let Some((setup, range, ty)) = self.mutable_range(name, value) {
                    self.bind_local(name, ty);
                    self.view_aliases.insert(name.into(), range);
                    self.em.writeln(&setup);
                    return true;
                }
            }
            Expr::Call {
                callee, args, line, ..
            } => {
                let Some(callee) = path(callee) else {
                    return false;
                };
                let Some((owner, _)) = callee.rsplit_once('.') else {
                    return false;
                };
                let Some(plan) = self.writeback.get(owner) else {
                    return false;
                };
                let Some(idx) = plan.constructors.get(&callee) else {
                    return false;
                };
                let Some((_, _, arg @ Expr::Ident(..))) = args.get(*idx) else {
                    self.em.diag(
                        "M_BLOOD_CURSOR",
                        *line,
                        "mutable cursor requires stable backing",
                    );
                    return false;
                };
                let key = format!("{name}.{}", plan.field);
                let backing = self.render_expr(arg, None);
                self.view_aliases.insert(key, View::Alias(backing));
            }
            _ => (),
        }
        false
    }

    pub(super) fn extend_cursor_call(&self, callee: &Expr, args: &mut Vec<String>) {
        let Expr::Field(base, _, _) = callee else {
            return;
        };
        let Expr::Ident(name, _) = base.as_ref() else {
            return;
        };
        let id = safe_ident(name);
        let Some(ty) = self.lookup_type(&id) else {
            return;
        };
        let Some(plan) = self.writeback.get(&ty).filter(|p| p.detached()) else {
            return;
        };
        if let Some(loan) = self.view_aliases.get(&format!("{id}.{}", plan.field)) {
            args.push(format!("mut {}", loan.value()));
        }
    }
}
