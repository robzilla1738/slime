//! A one-expression forwarding boundary can inline the annotated callee
//! without introducing extra parameter temporaries or changing its callers.
use super::{Expr, FnDecl, Item, Stmt};
use std::collections::BTreeMap;

pub(super) fn discover<'a>(items: impl Iterator<Item = &'a Item>) -> BTreeMap<String, FnDecl> {
    let functions: BTreeMap<_, _> = items
        .filter_map(|item| match item {
            Item::Fn(f) if !f.name.contains('.') => Some((f.name.as_str(), f)),
            _ => None,
        })
        .collect();
    functions
        .values()
        .filter_map(|f| {
            let expanded = expand(f, &functions)?;
            Some((f.name.clone(), expanded))
        })
        .collect()
}

fn expand(wrapper: &FnDecl, all: &BTreeMap<&str, &FnDecl>) -> Option<FnDecl> {
    let [Stmt::Expr(expr)] = wrapper.body.as_deref()? else {
        return None;
    };
    let call = match expr {
        Expr::TryQ(call, _) if !wrapper.fails.is_empty() => call.as_ref(),
        expr if wrapper.fails.is_empty() => expr,
        _ => return None,
    };
    let Expr::Call {
        callee,
        type_args,
        args,
        ..
    } = call
    else {
        return None;
    };
    let Expr::Ident(name, _) = callee.as_ref() else {
        return None;
    };
    let target = all.get(name.as_str())?;
    // Identical bindings avoid capture. Do not bypass capability, effect,
    // budget, default-parameter or ownership checks in either declaration.
    let [attr] = target.attrs.as_slice() else {
        return None;
    };
    if attr.name != "inline"
        || attr.args.as_slice() != ["always"]
        || wrapper.name == target.name
        || !type_args.is_empty()
        || !wrapper.generics.is_empty()
        || !target.generics.is_empty()
        || wrapper.needs != target.needs
        || wrapper.fails != target.fails
        || wrapper.ret_ty != target.ret_ty
        || wrapper.ret_view != target.ret_view
        || wrapper.origins != target.origins
        || wrapper.attrs.iter().any(|a| a.name != "inline")
        || wrapper.params.len() != args.len()
        || args.len() != target.params.len()
    {
        return None;
    }
    for ((source, dest), (mutable, take, arg)) in
        wrapper.params.iter().zip(&target.params).zip(args)
    {
        if source.name != dest.name
            || source.ty != dest.ty
            || source.is_mut != dest.is_mut
            || *mutable != dest.is_mut
            || source.is_take != dest.is_take
            || *take != dest.is_take
            || source.default.is_some()
            || dest.default.is_some()
            || !matches!(arg, Expr::Ident(id, _) if id==&source.name)
        {
            return None;
        }
    }
    let mut expanded = wrapper.clone();
    expanded.body = Some(target.body.as_ref()?.clone());
    Some(expanded)
}
