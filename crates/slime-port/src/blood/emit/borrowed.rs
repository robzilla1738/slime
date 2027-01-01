//! Scalar reads through borrowed trait results. The source implicitly reads
//! Copy scalars. Other values retain their view and backing loan.
use super::{is_float_type_name, is_int_type_name, type_components, BloodCtx, Expr, Item};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Methods {
    // Parameter position in the receiver or trait's type argument list.
    projections: BTreeMap<(String, String), usize>,
    bounds: BTreeMap<String, Vec<String>>,
}

fn split_application(name: &str) -> Option<(&str, Vec<&str>)> {
    let (owner, args) = name.strip_suffix('>')?.split_once('<')?;
    Some((owner, type_components(args).collect()))
}

impl Methods {
    pub(super) fn set_bounds(&mut self, params: &[String]) {
        self.bounds.clear();
        for declaration in params {
            if let Some((name, bounds)) = declaration.split_once(':') {
                self.bounds.insert(
                    name.trim().into(),
                    bounds.split('+').map(|b| b.trim().to_owned()).collect(),
                );
            }
        }
    }

    fn projected(&self, owner: &str, method: &str) -> Option<String> {
        let (name, types) = split_application(owner)?;
        let index = self.projections.get(&(name.into(), method.into()))?;
        Some(types.get(*index)?.to_string())
    }
}

impl BloodCtx<'_> {
    pub(super) fn index_borrowed_method(&mut self, item: &Item) {
        let (owner, parameters, methods) = match item {
            Item::Trait {
                name,
                generics,
                methods,
                ..
            } => (
                name.clone(),
                generics
                    .iter()
                    .map(|ty| ty.split(':').next().unwrap_or(ty).to_owned())
                    .collect::<Vec<_>>(),
                methods,
            ),
            Item::Impl(decl) => {
                let ty = self.fmt_type(&decl.target);
                let Some((owner, args)) = split_application(&ty) else {
                    return;
                };
                (
                    owner.into(),
                    args.into_iter().map(str::to_owned).collect(),
                    &decl.methods,
                )
            }
            _ => return,
        };
        for method in methods {
            if !method.ret_view || !method.fails.is_empty() {
                continue;
            }
            let Some(ty) = &method.ret_ty else {
                continue;
            };
            let output = self.fmt_type(ty);
            if let Some(index) = parameters.iter().position(|param| *param == output) {
                self.borrowed_methods
                    .projections
                    .insert((owner.clone(), method.name.clone()), index);
            }
        }
    }

    pub(super) fn borrowed_scalar(&self, callee: &Expr) -> Option<String> {
        let Expr::Field(receiver, method, _) = callee else {
            return None;
        };
        if !self
            .borrowed_methods
            .projections
            .keys()
            .any(|(_, name)| name == method)
        {
            return None;
        }
        let owner = self.infer_expr_type(receiver)?;
        let ty = self
            .borrowed_methods
            .projected(&owner, method)
            .or_else(|| {
                self.borrowed_methods
                    .bounds
                    .get(&owner)?
                    .iter()
                    .find_map(|bound| self.borrowed_methods.projected(bound, method))
            })?;
        (is_int_type_name(&ty) || is_float_type_name(&ty) || ty == "bool").then_some(ty)
    }
}
