//! Rust evaluates map_or's default eagerly, before invoking a callback.
//! Matching the pair preserves this even when both expressions mutate state.
use super::{unwrap_parens, Emitter};
use quote::quote;
use syn::{parse_quote, visit::Visit, Expr, ExprMethodCall, Pat};

#[derive(Default)]
struct NeedsClosure {
    has_return: bool,
    unsupported: bool,
}

impl<'ast> Visit<'ast> for NeedsClosure {
    // Returns inside local items and const type expressions have their own scope.
    fn visit_item(&mut self, _: &'ast syn::Item) {}
    fn visit_type(&mut self, _: &'ast syn::Type) {}
    fn visit_pat(&mut self, _: &'ast Pat) {}

    fn visit_macro(&mut self, _: &'ast syn::Macro) {
        self.unsupported = true;
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Return(_) => self.has_return = true,
            Expr::Try(_) | Expr::Yield(_) => self.unsupported = true,
            Expr::Closure(_) => {}
            _ => syn::visit::visit_expr(self, expr),
        }
    }
}

pub(super) fn inline_callback(c: &syn::ExprClosure) -> Option<(&Pat, &Expr)> {
    if c.inputs.len() != 1
        || c.capture.is_some()
        || c.asyncness.is_some()
        || !matches!(c.output, syn::ReturnType::Default)
    {
        return None;
    }
    let mut control = NeedsClosure::default();
    control.visit_expr(&c.body);
    if control.has_return || control.unsupported {
        return None;
    }
    let pat = match &c.inputs[0] {
        Pat::Type(typed) => &*typed.pat,
        pat => pat,
    };
    Some((pat, &c.body))
}

fn return_closure_body(c: &syn::ExprClosure) -> bool {
    if c.inputs.len() != 1 || c.capture.is_some() || c.asyncness.is_some() {
        return false;
    }
    let mut control = NeedsClosure::default();
    control.visit_expr(&c.body);
    control.has_return && !control.unsupported
}

impl Emitter {
    pub(super) fn map_or(&mut self, call: &ExprMethodCall) -> Option<String> {
        if call.method != "map_or" || call.turbofish.is_some() || call.args.len() != 2 {
            return None;
        }
        let receiver = &call.receiver;
        let ty = self.infer_simple_expr_type(receiver)?;
        let resolved = self.index.resolve_type_alias(&ty);
        if !resolved.starts_with("Option<") || self.file_local_names.contains("Option") {
            return None;
        }
        let default = &call.args[0];
        let (pat, body): (Pat, Expr) = match unwrap_parens(&call.args[1]) {
            Expr::Closure(c) => {
                if let Some((pat, body)) = inline_callback(c) {
                    (pat.clone(), body.clone())
                } else if return_closure_body(c) {
                    let arg_tmp = self.fresh_slice_tmp("__mapped", &[]);
                    let fn_tmp = self.fresh_slice_tmp("__map_fn", &[]);
                    let closure_expr = self.render_expr(&call.args[1]);
                    let recv_rendered = self.render_expr(receiver);
                    let default_rendered = self.render_expr(default);
                    return Some(format!(
                        "(match ({recv_rendered}, {default_rendered}) {{\n    (Some({arg_tmp}), _) => {{\n        let {fn_tmp} = {closure_expr}\n        {fn_tmp}({arg_tmp})\n    }},\n    (None, fallback) => fallback,\n}})"
                    ));
                } else {
                    return None;
                }
            }
            Expr::Path(path) if path.qself.is_none() => {
                let root = path.path.segments.first()?.ident.to_string();
                let temp = self.fresh_slice_tmp("__mapped", &[&root]);
                let name = syn::Ident::new(&temp, call.method.span());
                (parse_quote!(#name), parse_quote!(#path(#name)))
            }
            _ => return None,
        };
        let expr: Expr = syn::parse2(quote! {
            match (#receiver, #default) {
                (Some(#pat), _) => #body,
                (None, fallback) => fallback,
            }
        })
        .ok()?;
        Some(format!("({})", self.render_expr(&expr)))
    }
}
