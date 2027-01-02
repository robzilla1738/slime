//! Reify Rust's generic text conversion bounds. An owned String must move through
//! the conversion, while a borrowed str needs fresh storage at the call
//! to into(), which need not be at the beginning of the function.
use crate::index::CrateIndex;
use syn::{FnArg, GenericArgument, Item, PathArguments, Signature, Type, TypeParamBound};

#[derive(Default)]
pub(crate) struct TextBound {
    enabled: bool,
    as_ref_enabled: bool,
    used: bool,
    used_as_ref: bool,
}

impl TextBound {
    pub(super) fn for_items_in_module(
        items: &[Item],
        module_dot: &str,
        index: Option<&CrateIndex>,
    ) -> Self {
        let mut local = crate::collect_file_local_names(items);
        let mut glob_shadows_into = false;
        let mut glob_shadows_as_ref = false;
        let mut has_glob = false;
        for item in items {
            let Item::Use(import) = item else { continue };
            let mut leaves = Vec::new();
            crate::collect_use_leaves(&import.tree, Vec::new(), &mut leaves);
            for leaf in leaves {
                let (path, alias) = leaf.split_once(" as ").unwrap_or((&leaf, ""));
                let name = if alias.is_empty() {
                    path.rsplit('.').next().unwrap_or("")
                } else {
                    alias
                };
                if name == "*" {
                    has_glob = true;
                    match index {
                        Some(idx) => {
                            glob_shadows_into |= idx.glob_import_may_shadow(
                                path,
                                module_dot,
                                &["std", "core", "alloc", "Into", "String", "RustIntoText"],
                            );
                            glob_shadows_as_ref |= idx.glob_import_may_shadow(
                                path,
                                module_dot,
                                &["std", "core", "AsRef", "str", "RustAsText"],
                            );
                        }
                        None => {
                            glob_shadows_into = true;
                            glob_shadows_as_ref = true;
                        }
                    }
                    continue;
                }
                match (name, path) {
                    ("Into", "std.convert.Into" | "core.convert.Into")
                    | ("AsRef", "std.convert.AsRef" | "core.convert.AsRef")
                    | ("String", "std.string.String" | "alloc.string.String") => {}
                    _ => {
                        local.insert(name.to_owned());
                    }
                }
            }
        }
        let enabled = !(glob_shadows_into || (has_glob && index.is_none()))
            && !["std", "core", "alloc", "Into", "String", "RustIntoText"]
                .iter()
                .any(|name| local.contains(*name));
        let as_ref_enabled = !(glob_shadows_as_ref || (has_glob && index.is_none()))
            && !["std", "core", "AsRef", "str", "RustAsText"]
                .iter()
                .any(|name| local.contains(*name));
        Self {
            enabled,
            as_ref_enabled,
            used: false,
            used_as_ref: false,
        }
    }

    pub(super) fn specialize(&mut self, sig: &Signature) -> Option<Signature> {
        if (!self.enabled && !self.as_ref_enabled)
            || (sig.generics.params.is_empty()
                && !sig.inputs.iter().any(|arg| {
                    matches!(arg, FnArg::Typed(p) if is_text_bound(&p.ty) || is_as_ref_str_bound(&p.ty))
                }))
        {
            return None;
        }
        if sig.generics.type_params().any(|p| {
            matches!(
                p.ident.to_string().as_str(),
                "Into" | "AsRef" | "String" | "RustIntoText" | "RustAsText"
            )
        }) {
            return None;
        }
        let mut sig = sig.clone();
        let mut changed = false;
        let mut changed_as_ref = false;
        let mut names = Vec::new();
        for param in sig.generics.type_params_mut() {
            names.push(param.ident.clone());
            if self.enabled {
                changed |= rewrite_bounds(&mut param.bounds);
            }
            if self.as_ref_enabled {
                changed_as_ref |= rewrite_as_ref_bounds(&mut param.bounds);
            }
        }
        if let Some(clause) = &mut sig.generics.where_clause {
            for predicate in &mut clause.predicates {
                let syn::WherePredicate::Type(pred) = predicate else {
                    continue;
                };
                let Type::Path(ty) = &pred.bounded_ty else {
                    continue;
                };
                if pred.lifetimes.is_none()
                    && ty.qself.is_none()
                    && ty.path.get_ident().is_some_and(|id| names.contains(id))
                {
                    if self.enabled {
                        changed |= rewrite_bounds(&mut pred.bounds);
                    }
                    if self.as_ref_enabled {
                        changed_as_ref |= rewrite_as_ref_bounds(&mut pred.bounds);
                    }
                }
            }
        }
        for (position, arg) in sig.inputs.iter_mut().enumerate() {
            let FnArg::Typed(p) = arg else { continue };
            if self.enabled && is_text_bound(&p.ty) {
                let mut name = quote::format_ident!("RustTextArg{}", position);
                while sig.generics.type_params().any(|param| param.ident == name) {
                    name = quote::format_ident!("{}_", name);
                }
                sig.generics
                    .params
                    .push(syn::parse_quote!(#name: RustIntoText));
                *p.ty = syn::parse_quote!(#name);
                changed = true;
            } else if self.as_ref_enabled && is_as_ref_str_bound(&p.ty) {
                let mut name = quote::format_ident!("RustAsTextArg{}", position);
                while sig.generics.type_params().any(|param| param.ident == name) {
                    name = quote::format_ident!("{}_", name);
                }
                sig.generics
                    .params
                    .push(syn::parse_quote!(#name: RustAsText));
                *p.ty = syn::parse_quote!(#name);
                changed_as_ref = true;
            }
        }
        self.used |= changed;
        self.used_as_ref |= changed_as_ref;
        (changed || changed_as_ref).then_some(sig)
    }

    pub(super) fn emit(&self, out: &mut String, indent: usize) {
        let prefix = "    ".repeat(indent);
        if self.used {
            for line in ADAPTER.lines() {
                out.push_str(&prefix);
                out.push_str(line);
                out.push('\n');
            }
        }
        if self.used_as_ref {
            for line in AS_REF_ADAPTER.lines() {
                out.push_str(&prefix);
                out.push_str(line);
                out.push('\n');
            }
        }
    }
}

fn is_text_bound(ty: &Type) -> bool {
    let Type::ImplTrait(it) = ty else {
        return false;
    };
    if it.bounds.len() != 1 {
        return false;
    }
    it.bounds.first().is_some_and(is_into_string)
}

fn is_as_ref_str_bound(ty: &Type) -> bool {
    let Type::ImplTrait(it) = ty else {
        return false;
    };
    if it.bounds.len() != 1 {
        return false;
    }
    it.bounds.first().is_some_and(is_as_ref_str)
}

fn rewrite_bounds(
    bounds: &mut syn::punctuated::Punctuated<TypeParamBound, syn::Token![+]>,
) -> bool {
    let mut changed = false;
    for bound in bounds {
        if is_into_string(bound) {
            *bound = syn::parse_quote!(RustIntoText);
            changed = true;
        }
    }
    changed
}

fn rewrite_as_ref_bounds(
    bounds: &mut syn::punctuated::Punctuated<TypeParamBound, syn::Token![+]>,
) -> bool {
    let mut changed = false;
    for bound in bounds {
        if is_as_ref_str(bound) {
            *bound = syn::parse_quote!(RustAsText);
            changed = true;
        }
    }
    changed
}

fn is_as_ref_str(bound: &TypeParamBound) -> bool {
    let TypeParamBound::Trait(bound) = bound else {
        return false;
    };
    if bound.lifetimes.is_some() || !matches!(bound.modifier, syn::TraitBoundModifier::None) {
        return false;
    }
    let Some(last) = bound.path.segments.last() else {
        return false;
    };
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return false;
    };
    if args.args.len() != 1 {
        return false;
    }
    let Some(GenericArgument::Type(Type::Path(target))) = args.args.first() else {
        return false;
    };
    if target.qself.is_some() {
        return false;
    }
    let path = |p: &syn::Path| {
        p.segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::")
    };
    matches!(
        path(&bound.path).as_str(),
        "AsRef" | "std::convert::AsRef" | "core::convert::AsRef"
    ) && path(&target.path) == "str"
}

fn is_into_string(bound: &TypeParamBound) -> bool {
    let TypeParamBound::Trait(bound) = bound else {
        return false;
    };
    if bound.lifetimes.is_some() || !matches!(bound.modifier, syn::TraitBoundModifier::None) {
        return false;
    }
    let Some(last) = bound.path.segments.last() else {
        return false;
    };
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return false;
    };
    if args.args.len() != 1 {
        return false;
    }
    let Some(GenericArgument::Type(Type::Path(target))) = args.args.first() else {
        return false;
    };
    if target.qself.is_some() {
        return false;
    }
    let path = |p: &syn::Path| {
        p.segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::")
    };
    matches!(
        path(&bound.path).as_str(),
        "Into" | "std::convert::Into" | "core::convert::Into"
    ) && matches!(
        path(&target.path).as_str(),
        "String" | "std::string::String" | "alloc::string::String"
    )
}

const AS_REF_ADAPTER: &str = r#"trait RustAsText {
    fn as_ref(self) -> str from self
}
impl RustAsText for str {
    fn as_ref(self) -> str from self { self }
}
impl RustAsText for String {
    fn as_ref(self) -> str from self { self.as_str() }
}"#;

const ADAPTER: &str = r#"trait RustIntoText {
    fn into(take self) -> String
}
impl RustIntoText for str {
    fn into(take self) -> String { self.to_string() }
}
impl RustIntoText for String {
    fn into(take self) -> String { self }
}
impl RustIntoText for char {
    fn into(take self) -> String {
        let mut text = String.new()
        text.push(self)
        text
    }
}"#;
