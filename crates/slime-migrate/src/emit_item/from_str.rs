//! A standard FromStr implementation becomes a static method. Give the
//! method its actual error type before removing the trait declaration.
use super::{standard_trait_paths, trait_path};
use crate::keywords::escape_ident;
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    visit_mut::{self, VisitMut},
    ImplItem, ImplItemFn, Item, ItemImpl, Type,
};

struct ErrorType<'a>(&'a Type);

impl VisitMut for ErrorType<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(p) = ty {
            if p.qself.is_none()
                && p.path.segments.len() == 2
                && p.path.segments[0].ident == "Self"
                && p.path.segments[1].ident == "Err"
            {
                *ty = self.0.clone();
                return;
            }
        }
        visit_mut::visit_type_mut(self, ty);
    }
}

fn owner(imp: &ItemImpl) -> Option<String> {
    let Type::Path(path) = &*imp.self_ty else {
        return None;
    };
    let name = path.path.get_ident()?;
    imp.items
        .iter()
        .any(|it| matches!(it,ImplItem::Fn(m) if m.sig.ident == "from_str"))
        .then(|| escape_ident(&name.to_string()))
}

pub(super) fn inherent(imp: &ItemImpl, methods: &BTreeMap<String, ImplItemFn>) -> Option<ItemImpl> {
    imp.trait_.as_ref()?;
    let parser = methods.get(&owner(imp)?)?;
    let mut inherent = imp.clone();
    inherent.trait_ = None;
    inherent.items = vec![ImplItem::Fn(parser.clone())];
    Some(inherent)
}

fn adapter(imp: &ItemImpl, paths: &BTreeSet<String>) -> Option<ImplItemFn> {
    if !paths.contains(&trait_path(imp)?) || !imp.generics.params.is_empty() {
        return None;
    }
    let (error, method) = match imp.items.as_slice() {
        [ImplItem::Type(error), ImplItem::Fn(method)]
        | [ImplItem::Fn(method), ImplItem::Type(error)] => (error, method),
        _ => return None,
    };
    if error.ident != "Err" || method.sig.ident != "from_str" || method.sig.inputs.len() != 1 {
        return None;
    }
    let mut method = method.clone();
    ErrorType(&error.ty).visit_impl_item_fn_mut(&mut method);
    method.vis = syn::parse_quote!(pub);
    Some(method)
}

pub(crate) fn adapters(items: &[Item]) -> BTreeMap<String, ImplItemFn> {
    let paths = standard_trait_paths(items, "str", "FromStr");
    let mut methods = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    for item in items {
        let Item::Impl(imp) = item else { continue };
        let Some(key) = owner(imp) else { continue };
        let Some(method) = adapter(imp, &paths) else {
            blocked.insert(key);
            continue;
        };
        if methods.insert(key.clone(), method).is_some() {
            blocked.insert(key);
        }
    }
    methods.retain(|ty, _| !blocked.contains(ty));
    methods
}
