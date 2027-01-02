//! Resolve target-independent Rust size constants before emitting types and values.
//! Host layouts are never an oracle for the target ABI.
use std::collections::{BTreeMap, BTreeSet};

use syn::{
    visit::Visit,
    visit_mut::{self, VisitMut},
    Expr, GenericArgument, Item, Lit, PathArguments, Type, UseTree,
};

#[derive(Default)]
struct Layout {
    imports: BTreeMap<String, Vec<String>>,
    wildcard: bool,
    aliases: BTreeMap<String, Type>,
    shadowed: BTreeSet<String>,
    parameters: BTreeSet<String>,
}

impl Layout {
    fn import(&mut self, tree: &UseTree, prefix: &mut Vec<String>) {
        let (name, local) = match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.import(&path.tree, prefix);
                prefix.pop();
                return;
            }
            UseTree::Group(group) => {
                for member in &group.items {
                    self.import(member, prefix);
                }
                return;
            }
            UseTree::Glob(_) => {
                self.wildcard = true;
                return;
            }
            UseTree::Name(n) => (n.ident.to_string(), n.ident.to_string()),
            UseTree::Rename(r) => (r.ident.to_string(), r.rename.to_string()),
        };
        let mut path = prefix.clone();
        if name != "self" {
            path.push(name);
        }
        let local = if local == "self" {
            path.last().cloned().unwrap_or_default()
        } else {
            local
        };
        // Resolve only after collecting the entire scope: a later import
        // can rebind the leading "core" or "std" in an earlier use tree.
        if self.imports.insert(local.clone(), path).is_some() {
            self.shadowed.insert(local);
        }
    }

    fn standard(&self, name: &str) -> bool {
        matches!(name, "core" | "std")
            && !self.shadowed.contains(name)
            && !self.parameters.contains(name)
            && !self.aliases.contains_key(name)
            && !self.imports.contains_key(name)
    }

    fn size(&self, ty: &Type, depth: usize) -> Option<u32> {
        if depth > 64 {
            return None;
        }
        match ty {
            Type::Tuple(t) if t.elems.is_empty() => Some(0),
            Type::Paren(t) => self.size(&t.elem, depth + 1),
            Type::Array(a) => {
                let Expr::Lit(lit) = &a.len else { return None };
                let Lit::Int(n) = &lit.lit else { return None };
                self.size(&a.elem, depth + 1)?
                    .checked_mul(n.base10_parse().ok()?)
            }
            Type::Path(t) if t.qself.is_none() => {
                let ident = t.path.get_ident()?.to_string();
                if self.imports.contains_key(&ident)
                    || self.shadowed.contains(&ident)
                    || self.parameters.contains(&ident)
                {
                    return None;
                }
                if let Some(alias) = self.aliases.get(&ident) {
                    return self.size(alias, depth + 1);
                }
                match ident.as_str() {
                    "u8" | "i8" | "bool" => Some(1),
                    "u16" | "i16" => Some(2),
                    "u32" | "i32" | "f32" | "char" => Some(4),
                    "u64" | "i64" | "f64" => Some(8),
                    "u128" | "i128" => Some(16),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn constant(&self, call: &syn::ExprCall) -> Option<u32> {
        if self.wildcard || !call.args.is_empty() {
            return None;
        }
        let Expr::Path(p) = &*call.func else {
            return None;
        };
        if p.qself.is_some() {
            return None;
        }
        let path: Vec<_> = p
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if self.shadowed.contains(path.first()?) || self.parameters.contains(path.first()?) {
            return None;
        }
        let resolved;
        let segments = if let Some(import) = self.imports.get(path.first()?) {
            resolved = import.iter().chain(&path[1..]).cloned().collect::<Vec<_>>();
            &resolved
        } else {
            &path
        };
        let known = matches!(segments.as_slice(), [root, m, f]
            if self.standard(root) && m == "mem" && f == "size_of");
        if !known {
            return None;
        }
        let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
            return None;
        };
        if args.args.len() != 1 {
            return None;
        }
        let GenericArgument::Type(ty) = args.args.first()? else {
            return None;
        };
        self.size(ty, 0)
    }
}

// A generic parameter or a block-local item can change what a name means.
// Conservatively leave the original expression in ambiguous scopes.
impl<'ast> Visit<'ast> for Layout {
    fn visit_type_param(&mut self, t: &'ast syn::TypeParam) {
        self.parameters.insert(t.ident.to_string());
    }
    fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {}
}

impl VisitMut for Layout {
    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        if !block.stmts.iter().any(|s| matches!(s, syn::Stmt::Item(_))) {
            visit_mut::visit_block_mut(self, block);
        }
    }

    fn visit_item_mod_mut(&mut self, module: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut module.content {
            fold(items);
        }
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        visit_mut::visit_expr_mut(self, expr);
        let Expr::Call(call) = expr else { return };
        if let Some(size) = self.constant(call) {
            let span = call.paren_token.span.open();
            *expr = Expr::Lit(syn::ExprLit {
                attrs: std::mem::take(&mut call.attrs),
                lit: Lit::Int(syn::LitInt::new(&format!("{size}usize"), span)),
            });
        }
    }
}

pub(crate) fn fold(items: &mut [Item]) {
    let mut scope = Layout::default();
    for item in items.iter() {
        match item {
            Item::Type(t) if t.generics.params.is_empty() && t.attrs.is_empty() => {
                let name = t.ident.to_string();
                if scope
                    .aliases
                    .insert(name.clone(), (*t.ty).clone())
                    .is_some()
                {
                    scope.shadowed.insert(name);
                }
            }
            Item::Use(u) => {
                if u.attrs
                    .iter()
                    .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
                {
                    // A conditional import may shadow any apparent primitive.
                    scope.wildcard = true;
                }
                scope.import(&u.tree, &mut Vec::new());
            }
            Item::Union(u) => {
                scope.shadowed.insert(u.ident.to_string());
            }
            Item::ExternCrate(c) => {
                if let Some((_, name)) = &c.rename {
                    scope.shadowed.insert(name.to_string());
                }
            }
            _ => scope
                .shadowed
                .extend(crate::collect_file_local_names(std::slice::from_ref(item))),
        }
    }
    for item in items {
        scope.parameters.clear();
        scope.visit_item(item);
        scope.visit_item_mut(item);
    }
}
