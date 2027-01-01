//! Slime's integer constant evaluator cannot call Rust's wrapping methods.
//! Fold only fixed-width powers backed by a checked Rust integer literal.
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    visit_mut::{self, VisitMut},
    Expr, ImplItem, Item, Lit, Stmt, Type, UnOp,
};

fn ungroup(expr: &Expr) -> &Expr {
    match expr {
        Expr::Group(g) => ungroup(&g.expr),
        Expr::Paren(p) => ungroup(&p.expr),
        _ => expr,
    }
}

fn literal(expr: &Expr) -> Option<(String, &str)> {
    let (sign, value) = match ungroup(expr) {
        Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => ("-", ungroup(&u.expr)),
        other => ("", other),
    };
    let Expr::Lit(value) = value else { return None };
    let Lit::Int(n) = &value.lit else { return None };
    Some((format!("{sign}{}", n.base10_digits()), n.suffix()))
}

#[derive(Clone, Default)]
struct Constants {
    // Qualified names include the owner of inherent associated constants.
    values: BTreeMap<String, Option<(String, String)>>,
    bindings: BTreeSet<String>,
}

impl Constants {
    fn record(&mut self, key: String, ty: &Type, expr: &Expr) {
        let Type::Path(t) = ty else { return };
        let Some(name) = t.path.get_ident() else {
            return;
        };
        let Some((digits, suffix)) = literal(expr) else {
            return;
        };
        if !suffix.is_empty() && name != suffix {
            return;
        }
        let ty = name.to_string();
        if self.bindings.contains(&ty) || self.bindings.contains("*") {
            return;
        }
        self.values
            .entry(key)
            .and_modify(|slot| *slot = None)
            .or_insert(Some((digits, ty)));
    }

    fn operand(&self, expr: &Expr) -> Option<(String, String)> {
        let Expr::Path(p) = ungroup(expr) else {
            let (digits, suffix) = literal(expr)?;
            return Some((digits, suffix.to_owned()));
        };
        if p.qself.is_some()
            || p.path.leading_colon.is_some()
            || p.path.segments.len() > 2
            || p.path.segments.iter().any(|s| !s.arguments.is_empty())
        {
            return None;
        }
        let key = p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::");
        self.values.get(&key)?.clone()
    }

    fn power(&self, expr: &Expr) -> Option<Expr> {
        let Expr::MethodCall(call) = ungroup(expr) else {
            return None;
        };
        if call.method != "wrapping_pow" || call.args.len() != 1 || call.turbofish.is_some() {
            return None;
        }
        let (base, ty) = self.operand(&call.receiver)?;
        let (exponent, exponent_ty) = self.operand(call.args.first()?)?;
        if !matches!(exponent_ty.as_str(), "" | "u32") {
            return None;
        }
        let n = exponent.parse::<u32>().ok()?;
        macro_rules! fixed_width {
            ($($int:ty),*) => {
                match ty.as_str() {
                    $(stringify!($int) => base.parse::<$int>().ok()?.wrapping_pow(n).to_string(),)*
                    _ => return None,
                }
            }
        }
        let value = fixed_width!(u8, u16, u32, u64, u128, i8, i16, i32, i64, i128);
        let magnitude = value.trim_start_matches('-');
        let span = call.method.span();
        let lit = syn::LitInt::new(&format!("{magnitude}{ty}"), span);
        Some(if value.starts_with('-') {
            syn::parse_quote_spanned!(span=> -#lit)
        } else {
            syn::parse_quote_spanned!(span=> #lit)
        })
    }
}

impl VisitMut for Constants {
    fn visit_item_const_mut(&mut self, item: &mut syn::ItemConst) {
        if let Some(result) = self.power(&item.expr) {
            *item.expr = result;
        }
    }

    fn visit_impl_item_const_mut(&mut self, item: &mut syn::ImplItemConst) {
        if let Some(result) = self.power(&item.expr) {
            item.expr = result;
        }
    }

    fn visit_item_mod_mut(&mut self, item: &mut syn::ItemMod) {
        if let Some((_, children)) = &mut item.content {
            fold(children);
        }
    }

    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        // A block-local item is visible throughout its block. Never substitute
        // through a shadowing local declaration or unclassified import.
        let mut local = None;
        for stmt in &block.stmts {
            if let Stmt::Item(item) = stmt {
                let Item::Const(c) = item else { return };
                let scope = local.get_or_insert_with(|| self.clone());
                let name = c.ident.to_string();
                scope.values.remove(&name);
                if !conditional(&c.attrs) {
                    scope.record(name, &c.ty, &c.expr);
                }
            }
        }
        visit_mut::visit_block_mut(local.as_mut().unwrap_or(self), block);
    }
}

fn conditional(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
}

pub(super) fn fold(items: &mut [Item]) {
    let mut constants = Constants {
        bindings: crate::collect_file_local_names(items),
        ..Default::default()
    };
    for item in items.iter() {
        if let Item::Use(u) = item {
            let mut lines = Vec::new();
            crate::collect_use_leaves(&u.tree, Vec::new(), &mut lines);
            for line in lines {
                if let Some(name) = line.rsplit(['.', ' ']).next() {
                    constants.bindings.insert(name.to_owned());
                }
            }
        }
    }
    for item in items.iter() {
        match item {
            Item::Const(c) if !conditional(&c.attrs) => {
                constants.record(c.ident.to_string(), &c.ty, &c.expr);
            }
            Item::Impl(i)
                if i.trait_.is_none() && i.generics.params.is_empty() && !conditional(&i.attrs) =>
            {
                let Type::Path(owner) = &*i.self_ty else {
                    continue;
                };
                let Some(name) = owner.path.get_ident() else {
                    continue;
                };
                for member in &i.items {
                    if let ImplItem::Const(c) = member {
                        if !conditional(&c.attrs) {
                            constants.record(format!("{name}::{}", c.ident), &c.ty, &c.expr);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for item in items {
        constants.visit_item_mut(item);
    }
}
