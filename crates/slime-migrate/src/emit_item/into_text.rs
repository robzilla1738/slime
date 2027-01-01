//! Reify Rust's generic text conversion bounds. An owned String must move through
//! the conversion, while a borrowed str needs fresh storage at the call
//! to into(), which need not be at the beginning of the function.
use syn::{FnArg, GenericArgument, Item, PathArguments, Signature, Type, TypeParamBound};

#[derive(Default)]
pub(crate) struct TextBound {
    enabled: bool,
    used: bool,
}

impl TextBound {
    pub(super) fn for_items(items: &[Item]) -> Self {
        let mut local = crate::collect_file_local_names(items);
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
                match (name, path) {
                    ("Into", "std.convert.Into" | "core.convert.Into")
                    | ("String", "std.string.String" | "alloc.string.String") => {}
                    _ => {
                        local.insert(name.to_owned());
                    }
                }
            }
        }
        let enabled = ![
            "std",
            "core",
            "alloc",
            "Into",
            "String",
            "RustIntoText",
            "*",
        ]
        .iter()
        .any(|name| local.contains(*name));
        Self {
            enabled,
            used: false,
        }
    }

    pub(super) fn specialize(&mut self, sig: &Signature) -> Option<Signature> {
        if !self.enabled
            || (sig.generics.params.is_empty()
                && !sig
                    .inputs
                    .iter()
                    .any(|arg| matches!(arg, FnArg::Typed(p) if is_text_bound(&p.ty))))
        {
            return None;
        }
        if sig.generics.type_params().any(|p| {
            matches!(
                p.ident.to_string().as_str(),
                "Into" | "String" | "RustIntoText"
            )
        }) {
            return None;
        }
        let mut sig = sig.clone();
        let mut changed = false;
        let mut names = Vec::new();
        for param in sig.generics.type_params_mut() {
            names.push(param.ident.clone());
            changed |= rewrite_bounds(&mut param.bounds);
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
                    changed |= rewrite_bounds(&mut pred.bounds);
                }
            }
        }
        for (position, arg) in sig.inputs.iter_mut().enumerate() {
            let FnArg::Typed(p) = arg else { continue };
            if !is_text_bound(&p.ty) {
                continue;
            }
            let mut name = quote::format_ident!("RustTextArg{}", position);
            while sig.generics.type_params().any(|param| param.ident == name) {
                name = quote::format_ident!("{}_", name);
            }
            sig.generics
                .params
                .push(syn::parse_quote!(#name: RustIntoText));
            *p.ty = syn::parse_quote!(#name);
            changed = true;
        }
        self.used |= changed;
        changed.then_some(sig)
    }

    pub(super) fn emit(&self, out: &mut String, indent: usize) {
        if !self.used {
            return;
        }
        let prefix = "    ".repeat(indent);
        for line in ADAPTER.lines() {
            out.push_str(&prefix);
            out.push_str(line);
            out.push('\n');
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

const ADAPTER: &str = r#"pub trait RustIntoText {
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
