//! Evaluate the source before entering the local scope of the generator.
use super::{safe_ident, BTreeMap, BloodCtx, Expr};

impl BloodCtx<'_> {
    pub(super) fn comprehension(
        &mut self,
        value: &Expr,
        name: &str,
        input: &Expr,
        expected: Option<&str>,
    ) -> String {
        let index = safe_ident(name);
        let mut base = "_blood_sequence".to_owned();
        while ["", "_start", "_end"].iter().any(|suffix| {
            let candidate = format!("{base}{suffix}");
            candidate == index
                || self.lookup_type(&candidate).is_some()
                || self.own.contains(&candidate)
        }) {
            base.push('_');
        }
        let inner = self.infer_for_var_type(input);
        let (preamble, capacity, iter) = if let Expr::Binary("..", lo, hi, _) = input {
            let low = self.render_expr(lo, inner.as_deref());
            let high = self.render_expr(hi, inner.as_deref());
            let lo = format!("{base}_start");
            let hi = format!("{base}_end");
            // A distance may exceed the signed element width. Split at -1
            // before widening so even MIN..MAX never negates the minimum.
            let distance = match inner.as_deref() {
                Some("usize") => format!("{hi} - {lo}"),
                Some(ty) if ty.starts_with('i') => format!(
                    "if {lo} < 0{ty} && {hi} >= 0{ty} {{ (-1{ty} - {lo}).to_usize() + 1usize + {hi}.to_usize() }} else {{ ({hi} - {lo}).to_usize() }}"
                ),
                _ => format!("({hi} - {lo}).to_usize()"),
            };
            (
                format!("let {lo} = {low}\nlet {hi} = {high}\n"),
                format!("if {hi} > {lo} {{ {distance} }} else {{ 0usize }}"),
                format!("{lo}..{hi}"),
            )
        } else {
            (
                String::new(),
                "0usize".to_owned(),
                self.render_for_iter(input, inner.as_deref()),
            )
        };
        self.local_types.push(BTreeMap::new());
        if let Some(ty) = inner {
            self.bind_local(&index, ty);
        }
        let elem = expected
            .and_then(|t| t.strip_prefix("Vec<")?.strip_suffix('>'))
            .map(str::to_owned)
            .or_else(|| self.infer_expr_type(value));
        let body = self.render_expr(value, elem.as_deref());
        self.local_types.pop();
        let annotation = elem.map(|t| format!(": Vec<{t}>")).unwrap_or_default();
        format!("{{ {preamble}let mut {base}{annotation} = Vec.with_capacity({capacity})\nfor {index} in {iter} {{ {base}.push({body}) }}\n{base} }}")
    }
}
