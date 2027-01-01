//! Vec-backed Rust iterators own their remaining elements. Reverse once so
//! Slime can move each front element out with pop, including non-Copy items.
use super::{standard_trait_paths, trait_path};
use crate::{index::CrateIndex, keywords::escape_ident, types::translate_type};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, ExprField, GenericArgument, ImplItem, ImplItemFn, Item, ItemImpl, Member, PathArguments,
    Stmt, Type,
};

#[derive(Default)]
pub(crate) struct OwnedIter {
    paths: BTreeMap<String, String>,
    emitted: bool,
}

impl OwnedIter {
    pub(super) fn for_items(items: &[Item], index: &CrateIndex) -> Self {
        let mut paths = BTreeMap::new();
        let mut blocked = BTreeSet::new();
        let mut standard = None;
        for item in items {
            let Item::Impl(imp) = item else { continue };
            let Some(name) = owner(imp) else { continue };
            let standard = standard.get_or_insert_with(|| iterator_paths(items));
            let Some(path) = trait_path(imp).filter(|path| standard.contains(path)) else {
                blocked.insert(name);
                continue;
            };
            let Some((element, field, _)) = forwarding_method(imp) else {
                blocked.insert(name);
                continue;
            };
            let field_ty = match &field.member {
                Member::Named(id) => index.field_type(&name, &escape_ident(&id.to_string())),
                Member::Unnamed(i) => index.tuple_field_type(&name, i.index as usize),
            };
            let ty = format!("Vec<{}>", translate_type(element, Some(&name)).text);
            if field_ty != Some(ty.as_str()) || paths.insert(name.clone(), path).is_some() {
                blocked.insert(name);
            }
        }
        paths.retain(|ty, _| !blocked.contains(ty));
        Self {
            paths,
            emitted: false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub(crate) fn handles(&self, ty: &str) -> bool {
        self.paths
            .contains_key(crate::types::strip_generic_args(ty))
    }

    pub(super) fn inherent(&mut self, imp: &ItemImpl) -> Option<ItemImpl> {
        if self.paths.is_empty() || *self.paths.get(&owner(imp)?)? != trait_path(imp)? {
            return None;
        }
        let (element, field, method) = forwarding_method(imp)?;
        let mut method = method.clone();
        method.vis = syn::parse_quote!(pub);
        method.sig.output = syn::parse_quote!(-> RustVecIntoIter<#element>);
        method.block = syn::parse_quote!({
            let mut items = #field;
            items.reverse();
            RustVecIntoIter { items: items }
        });
        let mut inherent = imp.clone();
        inherent.trait_ = None;
        inherent.items = vec![ImplItem::Fn(method)];
        self.emitted = true;
        Some(inherent)
    }

    pub(super) fn emit(&self, out: &mut String, indent: usize) {
        if !self.emitted {
            return;
        }
        let prefix = "    ".repeat(indent);
        for line in ITERATOR.lines() {
            out.push_str(&prefix);
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn iterator_paths(items: &[Item]) -> BTreeSet<String> {
    let mut names = crate::collect_file_local_names(items);
    for item in items {
        let Item::Use(import) = item else { continue };
        let mut leaves = Vec::new();
        crate::collect_use_leaves(&import.tree, Vec::new(), &mut leaves);
        for leaf in leaves {
            let name = leaf.split_once(" as ").map_or_else(
                || leaf.rsplit('.').next().unwrap_or_default(),
                |(_, name)| name,
            );
            names.insert(name.to_owned());
        }
    }
    if ["RustVecIntoIter", "Vec", "std", "alloc", "*"]
        .iter()
        .any(|n| names.contains(*n))
    {
        return BTreeSet::new();
    }
    let mut paths = standard_trait_paths(items, "iter", "IntoIterator");
    if !names.contains("IntoIterator") {
        paths.insert("IntoIterator".to_owned());
    }
    paths
}

fn owner(imp: &ItemImpl) -> Option<String> {
    let Type::Path(path) = &*imp.self_ty else {
        return None;
    };
    if path.path.segments.len() != 1
        || !imp
            .items
            .iter()
            .any(|it| matches!(it, ImplItem::Fn(m) if m.sig.ident == "into_iter"))
    {
        return None;
    }
    Some(escape_ident(&path.path.segments[0].ident.to_string()))
}

fn forwarding_method(imp: &ItemImpl) -> Option<(&Type, &ExprField, &ImplItemFn)> {
    let (mut item, mut iter, mut function) = (None, None, None);
    for part in &imp.items {
        match part {
            ImplItem::Type(t) if t.ident == "Item" && t.attrs.is_empty() => item = Some(&t.ty),
            ImplItem::Type(t) if t.ident == "IntoIter" && t.attrs.is_empty() => iter = Some(&t.ty),
            ImplItem::Fn(f) if f.sig.ident == "into_iter" => function = Some(f),
            _ => return None,
        }
    }
    let Type::Path(iter) = iter? else { return None };
    let mut segments = iter.path.segments.iter();
    let last = segments.next_back()?;
    if last.ident != "IntoIter"
        || !matches!(segments.next()?.ident.to_string().as_str(), "std" | "alloc")
        || segments.next()?.ident != "vec"
        || segments.next().is_some()
    {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    let GenericArgument::Type(element) = args.args.first()? else {
        return None;
    };
    if args.args.len() != 1
        || element.to_token_stream().to_string() != item?.to_token_stream().to_string()
    {
        return None;
    }
    let function = function?;
    let [Stmt::Expr(Expr::MethodCall(call), None)] = function.block.stmts.as_slice() else {
        return None;
    };
    let Expr::Field(field) = call.receiver.as_ref() else {
        return None;
    };
    if call.method != "into_iter"
        || !call.args.is_empty()
        || !matches!(field.base.as_ref(), Expr::Path(p) if p.path.is_ident("self"))
    {
        return None;
    }
    Some((element, field, function))
}

const ITERATOR: &str = r#"pub struct RustVecIntoIter<T> { items: Vec<T> }
impl<T> RustVecIntoIter<T> {
    pub fn next(mut self) -> Option<T> { self.items.pop() }
    pub fn len(self) -> usize { self.items.len() }
}"#;
