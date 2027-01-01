//! Lower a borrowed scalar slot to its original indexed place, so every
//! control-flow exit observes prior writes without a copy-back epilogue.
use super::{escape_ident, extract_elem_type, is_copy_scalar, unwrap_parens, Emitter};
use quote::ToTokens;
use syn::{
    visit_mut::{self, VisitMut},
    Expr, ExprForLoop, Ident, Pat, RangeLimits, UnOp,
};

struct Slots<'a> {
    item: &'a Ident,
    base: &'a Ident,
    index: &'a Ident,
    unresolved: bool,
}

impl VisitMut for Slots<'_> {
    fn visit_expr_mut(&mut self, node: &mut Expr) {
        if let Expr::Unary(deref) = node {
            if matches!(deref.op, UnOp::Deref(_))
                && matches!(unwrap_parens(&deref.expr), Expr::Path(p) if p.path.is_ident(self.item))
            {
                let (base, index) = (self.base, self.index);
                *node = syn::parse_quote_spanned!(self.item.span()=> #base[#index]);
                return;
            }
        }
        // The referent cannot escape into a closure. Macros may refer
        // to either name implicitly, including in captured format strings.
        if matches!(node, Expr::Closure(_) | Expr::Async(_)) {
            self.unresolved = true;
        }
        visit_mut::visit_expr_mut(self, node);
    }

    fn visit_macro_mut(&mut self, _: &mut syn::Macro) {
        self.unresolved = true;
    }

    fn visit_ident_mut(&mut self, id: &mut Ident) {
        // Includes binding shadowing and uses of the reference as a value.
        self.unresolved |= id == self.item || id == self.base;
    }
}

impl Emitter {
    pub(super) fn mutable_iteration(
        &mut self,
        loop_expr: &ExprForLoop,
        label: &str,
    ) -> Option<String> {
        let target = match unwrap_parens(&loop_expr.expr) {
            Expr::MethodCall(mc) if mc.method == "iter_mut" && mc.args.is_empty() => &mc.receiver,
            Expr::Reference(r) if r.mutability.is_some() => &r.expr,
            Expr::Path(p)
                if self
                    .lookup_local_info(&escape_ident(&p.path.get_ident()?.to_string()))?
                    .mut_reference =>
            {
                &loop_expr.expr
            }
            _ => return None,
        };
        let known = match unwrap_parens(&loop_expr.expr) {
            Expr::MethodCall(mc) => self.dispatch.known(&mc.method),
            _ => true,
        };
        let rendered = if known {
            self.indexed_loop(loop_expr, label, unwrap_parens(target))
        } else {
            None
        };
        if rendered.is_none() {
            self.flag(
                "M_MUT_ITER",
                loop_expr.for_token.span.start().line,
                "mutable iterator requires a proven place and nonescaping item borrows",
            );
        }
        rendered
    }

    fn indexed_loop(&mut self, source: &ExprForLoop, label: &str, target: &Expr) -> Option<String> {
        let Pat::Ident(pat) = source.pat.as_ref() else {
            return None;
        };
        if self.in_unsafe
            || pat.subpat.is_some()
            || pat.by_ref.is_some()
            || pat.mutability.is_some()
        {
            return None;
        }
        let (base, subrange) = match target {
            Expr::Index(sub) => {
                let Expr::Range(range) = unwrap_parens(&sub.index) else {
                    return None;
                };
                (unwrap_parens(&sub.expr), Some(range))
            }
            Expr::Unary(op)
                if matches!(op.op, UnOp::Deref(_)) && self.is_proven_safe_deref(target) =>
            {
                (unwrap_parens(&op.expr), None)
            }
            _ => (target, None),
        };
        let Expr::Path(path) = base else { return None };
        let base = path.path.get_ident()?;
        let name = escape_ident(&base.to_string());
        let ty = self
            .index
            .resolve_type_alias(self.lookup_local_type(&name)?);
        let vector = ty.starts_with("Vec<")
            && !self.index.copy_types.contains_key("Vec")
            && !self.index.type_aliases.contains_key("Vec")
            && self.dispatch.known(&syn::parse_quote!(iter_mut));
        if !(ty.starts_with('[') || vector)
            || !is_copy_scalar(self.index.resolve_type_alias(extract_elem_type(ty)?))
        {
            return None;
        }
        let tokens = source.to_token_stream().to_string();
        let avoid: Vec<_> = tokens
            .split(|c: char| !(c == '_' || c.is_alphanumeric()))
            .collect();
        let idx = self.fresh_slice_tmp("_slot_index", &avoid);
        let index = Ident::new(&idx, pat.ident.span());
        let mut slots = Slots {
            base,
            item: &pat.ident,
            index: &index,
            unresolved: false,
        };
        let mut body = source.body.clone();
        slots.visit_block_mut(&mut body);
        if slots.unresolved {
            return None;
        }
        let limit = format!("{name}.len()");
        let (bounds, prefix) = if let Some(range) = subrange {
            let lo = self.fresh_slice_tmp("_slot_lo", &avoid);
            let hi = self.fresh_slice_tmp("_slot_hi", &avoid);
            let start = range
                .start
                .as_deref()
                .map(|e| self.render_expr(e))
                .unwrap_or_else(|| "0usize".into());
            let end = range
                .end
                .as_deref()
                .map(|e| self.render_expr(e))
                .unwrap_or_else(|| limit.clone());
            let setup = format!("let {lo}: usize = {start}; let {hi}: usize = {end}; ");
            if matches!(range.limits, RangeLimits::Closed(_)) {
                let setup = format!("{setup}assert {hi} < {limit} && {lo} <= {hi} + 1usize; ");
                (format!("{lo}..({hi} + 1usize)"), setup)
            } else {
                let setup = format!("{setup}assert {lo} <= {hi} && {hi} <= {limit}; ");
                (format!("{lo}..{hi}"), setup)
            }
        } else {
            (format!("0usize..{limit}"), String::new())
        };
        self.push_type_scope();
        self.bind_local_type(idx.clone(), "usize");
        let block = self.render_block_isolated(&body);
        self.pop_type_scope();
        let statement = format!("{label}for {idx} in {bounds} {block}");
        Some(if prefix.is_empty() {
            statement
        } else {
            format!("{{ {prefix}{statement} }}")
        })
    }
}
