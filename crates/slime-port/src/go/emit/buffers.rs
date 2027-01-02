//! Byte slice construction and in-place re-slicing append. Stage both operands
//! before publishing a shorter length (Go permits overlapping source slices).

use super::{collect_mut_targets, safe_ident, Decl, Expr, GoCtx, GoFile, GoType};
use std::collections::BTreeSet;

pub(super) fn read_only_arrays(file: &GoFile) -> BTreeSet<String> {
    let mut written = BTreeSet::new();
    for d in &file.decls {
        if let Decl::Func(f) = d {
            if let Some(body) = &f.body {
                collect_mut_targets(body, &mut written);
            }
        }
    }
    file.decls
        .iter()
        .filter_map(|d| {
            let Decl::Var {
                name,
                init:
                    Some(Expr::CompositeLit {
                        ty: GoType::Array(n, t),
                        elems,
                        ..
                    }),
                ..
            } = d
            else {
                return None;
            };
            let local = safe_ident(name);
            (name.starts_with(char::is_lowercase)
                && !written.contains(&local)
                && n == "..."
                && matches!(t.as_ref(), GoType::Named(n) if n=="byte" || n=="uint8")
                && elems
                    .iter()
                    .all(|(key, e)| key.is_none() && matches!(e, Expr::Int(..))))
            .then_some(local)
        })
        .collect()
}

impl GoCtx {
    pub(super) fn make_bytes(&mut self, args: &[Expr]) -> Option<String> {
        let [Expr::TypeArg(GoType::Slice(elem), _), n, rest @ ..] = args else {
            return None;
        };
        if !matches!(elem.as_ref(), GoType::Named(n) if n=="byte" || n=="uint8") {
            return None;
        }
        self.helpers.insert(MAKE);
        let size = self.index_bound(n);
        match rest {
            [] => Some(format!("_go_make_bytes({size}, None)")),
            [cap] => Some(format!(
                "_go_make_bytes({size}, Some({}))",
                self.index_bound(cap)
            )),
            _ => None,
        }
    }

    pub(super) fn append_bytes(&mut self, target: &Expr, rhs: &Expr, line: usize) -> bool {
        let (Expr::Ident(dest, _), Expr::Call(callee, args, _)) = (target, rhs) else {
            return false;
        };
        if self.infer_expr_type(target).as_deref() != Some("Vec<u8>")
            || !matches!(callee.as_ref(), Expr::Ident(n,_) if n=="append")
        {
            return false;
        }
        let [base, values @ ..] = args.as_slice() else {
            return false;
        };
        let same = |expr: &Expr| matches!(expr,Expr::Ident(name,_) if name==dest);
        let d = safe_ident(dest);
        let len = match base {
            Expr::Slice(b, None, Some(hi), _, _) if same(b) => Some(self.index_bound(hi)),
            e if same(e) => None,
            _ => return false,
        };
        let fresh = |purpose: &str| {
            let mut var = format!("_go_{purpose}_{line}");
            while self.lookup_type(&var).is_some() || self.fn_ret_types.contains_key(&var) {
                var.push('_');
            }
            var
        };
        let size_name = fresh("len");
        let byte_name = fresh("item");
        let staged = (0..values.len())
            .map(|i| fresh(&format!("add{i}")))
            .collect::<Vec<_>>();
        self.em.writeln("{");
        self.em.indent += 1;
        if let Some(size) = &len {
            self.em.writeln(&format!("let {size_name} = {size}"));
        }
        let mut spread = false;
        for (i, v) in values.iter().enumerate() {
            let expr = if let Expr::Unary("...", src, _) = v {
                spread = true;
                self.helpers.insert(COPY);
                let array = match src.as_ref() {
                    Expr::Slice(base, None, None, _, _)
                        if matches!(base.as_ref(), Expr::Ident(..)) =>
                    {
                        super::go_root_ident(base).map(|name| safe_ident(&name))
                    }
                    _ => None,
                };
                let source = match array {
                    Some(id)
                        if self.byte_arrays.contains(&id) && self.lookup_type(&id).is_none() =>
                    {
                        format!("_go_array_{id}()")
                    }
                    _ => self.arg_bytes(src),
                };
                format!("_go_copy_bytes({source})")
            } else {
                self.render_expr(v, Some("u8"))
            };
            self.em.writeln(&format!("let {} = {expr}", staged[i]));
        }
        if len.is_some() {
            self.em.writeln(&format!("assert {size_name} <= {d}.len()"));
            self.em.writeln(&format!("{d}.truncate({size_name})"));
        }
        if spread {
            self.em.writeln(&format!(
                "for {byte_name} in {} {{ {d}.push({byte_name}) }}",
                staged[0]
            ));
        } else {
            for value in staged {
                self.em.writeln(&format!("{d}.push({value})"));
            }
        }
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }
}

pub(super) const COPY: &str = "
fn _go_copy_bytes(b: [u8]) -> Vec<u8> {
    let mut out = Vec.<u8>.with_capacity(b.len())
    for i in 0usize..b.len() { out.push(b[i]) }
    out
}
";

const MAKE: &str = "
fn _go_make_bytes(n: usize, cap: Option<usize>) -> Vec<u8> {
    let capacity = match cap { Some(c) => c, None => n }
    assert n <= capacity
    let mut out = Vec.<u8>.with_capacity(capacity)
    for i in 0usize..n { out.push(0u8) }
    out
}
";
