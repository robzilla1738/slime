//! Scalar reads through borrowed trait results. The source implicitly reads
//! Copy scalars. Other values retain their view and backing loan.
use super::{
    is_float_type_name, is_int_type_name, safe_ident, type_components, BloodCtx, Expr, Item,
    TypeExpr,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Methods {
    // Parameter position in the receiver or trait's type argument list.
    parameters: BTreeMap<String, Vec<String>>,
    associated: BTreeSet<(String, String)>,
    projections: BTreeMap<(String, String), usize>,
    bounds: BTreeMap<String, Vec<String>>,
    contracts: BTreeMap<(String, String), super::FnDecl>,
}

fn split_application(name: &str) -> Option<(&str, Vec<&str>)> {
    let (owner, args) = name.strip_suffix('>')?.split_once('<')?;
    Some((owner, type_components(args).collect()))
}

impl Methods {
    fn bind(&mut self, name: &str, params: &[String]) {
        if !params.is_empty() {
            self.parameters.insert(
                safe_ident(name),
                params
                    .iter()
                    .map(|s| s.split(':').next().unwrap_or(s).trim().to_owned())
                    .collect(),
            );
        }
    }

    // Substitute whole identifiers simultaneously, including nested applications.
    fn specialize(&self, key: &str, args: &[&str], ty: &str) -> String {
        let Some(formals) = self.parameters.get(key).filter(|v| v.len() == args.len()) else {
            return ty.to_owned();
        };
        let mut out = String::with_capacity(ty.len());
        let mut start = 0;
        for (end, c) in ty.char_indices().chain(std::iter::once((ty.len(), '\0'))) {
            if c.is_alphanumeric() || c == '_' {
                continue;
            }
            let word = &ty[start..end];
            out.push_str(
                formals
                    .iter()
                    .position(|k| k == word)
                    .map_or(word, |idx| args[idx]),
            );
            if end < ty.len() {
                out.push(c)
            }
            start = end + c.len_utf8();
        }
        out
    }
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

    pub(super) fn has_bound(&self, name: &str, bound: &str) -> bool {
        self.bounds.get(name).is_some_and(|bounds| {
            bounds
                .iter()
                .any(|ty| ty == bound || ty.split_once('<').is_some_and(|(base, _)| base == bound))
        })
    }

    // Associated methods have no self parameter. Slime selects them at
    // the bounded type, with all explicit arguments still in source order.
    pub(super) fn static_receiver(&self, bound: &str, method: &str) -> Option<String> {
        if !self
            .associated
            .contains(&(bound.to_owned(), method.to_owned()))
        {
            return None;
        }
        let mut matches = self.bounds.keys().filter(|key| self.has_bound(key, bound));
        let only = matches.next()?;
        matches.next().is_none().then(|| only.clone())
    }

    fn projected(&self, owner: &str, method: &str) -> Option<String> {
        let (name, types) = split_application(owner)?;
        let index = self.projections.get(&(name.into(), method.into()))?;
        Some(types.get(*index)?.to_string())
    }
}

impl BloodCtx<'_> {
    pub(super) fn index_borrowed_method(&mut self, item: &Item) {
        match item {
            Item::Fn(f) => self.borrowed_methods.bind(&f.name, &f.generics),
            Item::Struct(st) => self.borrowed_methods.bind(&st.name, &st.generics),
            Item::Trait {
                name,
                generics,
                methods,
                ..
            } if generics.is_empty() => {
                for method in methods {
                    self.borrowed_methods
                        .contracts
                        .insert((name.clone(), method.name.clone()), method.clone());
                }
            }
            _ => {}
        }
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
            if matches!(item, Item::Trait { .. })
                && !method
                    .params
                    .first()
                    .and_then(|p| p.ty.as_ref())
                    .is_some_and(|t| self.fmt_type(t) == "Self")
            {
                self.borrowed_methods
                    .associated
                    .insert((owner.clone(), method.name.clone()));
            }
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

    // Constrain a qualified call to its named trait. Concrete receiver
    // syntax alone could choose an inherent method or a built-in on Vec.
    pub(super) fn qualified_call(
        &mut self,
        callee: &Expr,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let Expr::Field(base, method, _) = callee else {
            return None;
        };
        let Expr::Ident(bound, _) = base.as_ref() else {
            return None;
        };
        let (_, _, receiver) = args.first()?;
        let decl = self
            .borrowed_methods
            .contracts
            .get(&(bound.clone(), method.clone()))?;
        if self.lookup_type(bound).is_some()
            || !decl.generics.is_empty()
            || !decl.fails.is_empty()
            || !decl.needs.is_empty()
            || decl.ret_view
            || args.len() != decl.params.len()
        {
            return None;
        }
        let concrete = self.infer_expr_type(receiver)?;
        if self.borrowed_methods.has_bound(&concrete, bound) {
            return None;
        }
        let id = format!("_blood_slot_{}_{}", safe_ident(bound), safe_ident(method));
        if self.own.contains(&id) {
            return None;
        }
        let mut params = Vec::new();
        let mut forwarded = Vec::new();
        let mut types = Vec::new();
        let mut modes = Vec::new();
        for (i, p) in decl.params.iter().enumerate() {
            let ty = self.fmt_type(p.ty.as_ref()?);
            let mode = if p.is_mut {
                "mut "
            } else if p.is_take {
                "take "
            } else {
                ""
            };
            if i == 0 {
                if ty != "Self" {
                    return None;
                }
                params.push(format!("{mode}a0: _BloodReceiver"));
                types.push(concrete.clone());
            } else {
                if ty.contains("Self") {
                    return None;
                }
                params.push(format!("{mode}a{i}: {ty}"));
                forwarded.push(format!("{mode}a{i}"));
                types.push(ty);
            }
            modes.push(p.is_mut);
        }
        let ret = decl
            .ret_ty
            .as_ref()
            .map(|t| self.fmt_type(t))
            .unwrap_or_else(|| "()".into());
        if ret.contains("Self") {
            return None;
        }
        let signature = params.join(", ");
        let call = format!("a0.{}({})", safe_ident(method), forwarded.join(", "));
        self.declare(
            &id,
            &format!(
                "fn {id}<_BloodReceiver: {}>({signature}) -> {ret} {{ {call} }}",
                safe_ident(bound)
            ),
        );
        let (setup, values) = self.call_inputs(callee, args, &types, &modes);
        let call = format!("{id}({})", values.join(", "));
        if setup.is_empty() {
            Some(call)
        } else {
            Some(format!("{{ {}\n{call} }}", setup.join("\n")))
        }
    }

    pub(super) fn field_type(&self, receiver: &str, field: &str) -> Option<String> {
        let (owner, args) = split_application(receiver).unwrap_or((receiver, vec![]));
        let ty = self.struct_fields.get(&(owner.into(), safe_ident(field)))?;
        Some(self.borrowed_methods.specialize(owner, &args, ty))
    }

    pub(super) fn method_inputs(
        &self,
        receiver: &str,
        method: &str,
        types: &[TypeExpr],
    ) -> (Vec<String>, Vec<bool>) {
        let (owner, mut args) = split_application(receiver).unwrap_or((receiver, vec![]));
        let key = safe_ident(&format!("{owner}.{method}"));
        let explicit = types
            .iter()
            .map(|t| self.type_argument(t))
            .collect::<Vec<_>>();
        args.extend(explicit.iter().map(String::as_str));
        let inputs = self
            .fn_param_types
            .get(&key)
            .and_then(|v| v.get(1..))
            .unwrap_or_default();
        let modes = self
            .fn_param_muts
            .get(&key)
            .and_then(|v| v.get(1..))
            .unwrap_or_default();
        (
            inputs
                .iter()
                .map(|ty| self.borrowed_methods.specialize(&key, &args, ty))
                .collect(),
            modes.to_vec(),
        )
    }

    pub(super) fn call_result(
        &self,
        receiver: &str,
        method: &str,
        types: &[TypeExpr],
    ) -> Option<String> {
        let (owner, args) = split_application(receiver).unwrap_or((receiver, vec![]));
        let key = safe_ident(&if owner.is_empty() {
            method.to_owned()
        } else {
            format!("{owner}.{method}")
        });
        let ty = self.fn_ret_types.get(&key)?;
        let explicit = types
            .iter()
            .map(|t| self.type_argument(t))
            .collect::<Vec<_>>();
        let mut args = args;
        args.extend(explicit.iter().map(String::as_str));
        Some(self.borrowed_methods.specialize(&key, &args, ty))
    }

    pub(super) fn read_optional(
        &mut self,
        expr: &Expr,
        value: String,
        expected: Option<&str>,
    ) -> String {
        if expected.is_some_and(|ty| ty.contains("view ")) {
            return value;
        }
        let Some(ty) = self.infer_expr_type(expr) else {
            return value;
        };
        let Some(t) = ty
            .strip_prefix("Option<view ")
            .and_then(|s| s.strip_suffix('>'))
        else {
            return value;
        };
        if !is_int_type_name(t) && !is_float_type_name(t) && !matches!(t, "bool" | "_BloodUnit") {
            return value;
        }
        self.declare(
            "read_optional",
            "fn _blood_read_optional<T: Copy>(v: Option<view T>) -> Option<T> {
    match v { .Some(x) => .Some(x.copied()), .None => .None }
}",
        );
        format!("_blood_read_optional({value})")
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
