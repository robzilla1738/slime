//! Rust Display has a borrowed formatter. Slime's text conversion returns an
//! owned String instead. Only eliminate the formatter for a single direct
//! write to it. Keep stateful formatting visible to the migration reviewer.
use super::*;
use crate::emit_expr::WriteArgs;
use std::collections::BTreeSet;
use syn::{parse_quote_spanned, Expr, Stmt};

pub(crate) fn paths(items: &[Item]) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let local = crate::collect_file_local_names(items);
    for root in ["std", "core"] {
        if !local.contains(root) {
            paths.insert(format!("{root}.fmt.Display"));
        }
    }
    for item in items {
        let Item::Use(import) = item else { continue };
        if !import.attrs.is_empty() {
            continue;
        }
        let mut imports = Vec::new();
        flatten_use_tree_with_mods(
            &import.tree,
            Vec::new(),
            &mut imports,
            false,
            &BTreeSet::new(),
        );
        for import in imports {
            let (path, alias) = import
                .split_once(" as ")
                .map_or((import.as_str(), None), |(k, v)| (k, Some(v)));
            let Some((root, rest)) = path.split_once('.') else {
                continue;
            };
            if !matches!(root, "std" | "core") || local.contains(root) {
                continue;
            }
            match rest {
                "fmt" => {
                    paths.insert(format!("{}.Display", alias.unwrap_or("fmt")));
                }
                "fmt.Display" => {
                    paths.insert(alias.unwrap_or("Display").to_owned());
                }
                _ => {}
            }
        }
    }
    paths
}

// A formatter can appear inside an argument or a nested macro. Preserve
// diagnostics whenever eliminating the parameter could leave a use behind.
fn mentions(tokens: proc_macro2::TokenStream, name: &syn::Ident) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Group(g) => mentions(g.stream(), name),
        proc_macro2::TokenTree::Ident(i) => i == *name,
        _ => false,
    })
}

pub(crate) fn adapter(method: &syn::ImplItemFn) -> Option<syn::ImplItemFn> {
    if method.sig.ident != "fmt" || method.sig.inputs.len() != 2 || method.sig.unsafety.is_some() {
        return None;
    }
    let FnArg::Typed(f) = &method.sig.inputs[1] else {
        return None;
    };
    let Pat::Ident(binding) = &*f.pat else {
        return None;
    };
    let is_formatter = |e: &Expr| matches!(e, Expr::Path(p) if p.path.is_ident(&binding.ident));
    let [Stmt::Expr(expr, None)] = method.block.stmts.as_slice() else {
        return None;
    };
    let span = method.sig.fn_token.span;
    let mut output = method.clone();
    output.sig = parse_quote_spanned!(span=> fn to_string(&self) -> String);
    output.block.stmts[0] = Stmt::Expr(
        match expr {
            Expr::MethodCall(call)
                if call.method == "write_str"
                    && call.args.len() == 1
                    && is_formatter(&call.receiver) =>
            {
                let arg = &call.args[0];
                if mentions(arg.to_token_stream(), &binding.ident) {
                    return None;
                }
                parse_quote_spanned!(span=> (#arg).to_string())
            }
            Expr::Macro(call) if call.mac.path.is_ident("write") => {
                let args = syn::parse2::<WriteArgs>(call.mac.tokens.clone()).ok()?;
                if !is_formatter(&args.dst) {
                    return None;
                }
                let body = args.rest;
                let (format, _, _) = crate::macros::parse_format_macro_args(&body)?;
                if mentions(body.clone(), &binding.ident) {
                    return None;
                }
                if format.replace("{{", "").contains('{') {
                    parse_quote_spanned!(span=> format!(#body))
                } else {
                    parse_quote_spanned!(span=> (format!(#body)).to_string())
                }
            }
            _ => return None,
        },
        None,
    );
    Some(output)
}

pub(crate) fn is_display(imp: &ItemImpl, paths: &BTreeSet<String>) -> bool {
    imp.trait_.as_ref().is_some_and(|(negative, path, _)| {
        let path = path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join(".");
        negative.is_none() && paths.contains(&path)
    })
}
