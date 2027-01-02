//! Lower string arguments as read-only bytes for packages which decode
//! byte sequences. Slicing and rebinding never allocate or validate UTF-8.
use super::{map_go_type, safe_ident, Expr, FuncDecl, GoCtx, GoType, Stmt};

pub(super) fn input(ty: &GoType, raw: bool) -> String {
    if raw && matches!(ty,GoType::Named(n) if n == "string") {
        "[u8]".into()
    } else {
        map_go_type(ty)
    }
}

pub(super) fn results(f: &FuncDecl, raw: bool) -> Vec<String> {
    if super::is_error_pair(&f.results) {
        return vec![format!("Result<{}, str>", map_go_type(&f.results[0].ty))];
    }
    if !raw {
        return f
            .results
            .iter()
            .map(|r| super::result_type(&r.ty))
            .collect();
    }
    if matches!(f.results.as_slice(), [r] if matches!(&r.ty, GoType::Named(n) if n=="error")) {
        return vec!["Result<(), String>".into()];
    }
    let borrowed = borrowed_results(f);
    f.results
        .iter()
        .zip(borrowed)
        .map(|(r, view)| {
            if view {
                "[u8]".into()
            } else if matches!(&r.ty,GoType::Named(n) if n=="string") {
                "_GoString".into()
            } else {
                super::result_type(&r.ty)
            }
        })
        .collect()
}

// Borrow a returned slice only when it provably denotes an input parameter.
// Other Go strings stay owned so temporaries cannot escape the callee.
fn borrowed_results(f: &FuncDecl) -> Vec<bool> {
    let mut slots = f
        .results
        .iter()
        .map(|r| matches!(&r.ty,GoType::Named(n) if n=="string") && r.name.is_empty())
        .collect::<Vec<_>>();
    let inputs = f
        .params
        .iter()
        .filter_map(|p| matches!(&p.ty,GoType::Named(t) if t=="string").then_some(p.name.as_str()))
        .collect::<Vec<_>>();
    fn check(stmts: &[Stmt], inputs: &[&str], slots: &mut [bool]) {
        let is_input =
            |expr: &Expr| matches!(expr, Expr::Ident(n,_) if inputs.contains(&n.as_str()));
        let is_view =
            |expr: &Expr| is_input(expr) || matches!(expr,Expr::Slice(b, ..) if is_input(b));
        for stmt in stmts {
            match stmt {
                Stmt::Return(vals, _) => {
                    for (i, slot) in slots.iter_mut().enumerate() {
                        *slot &= vals.get(i).is_some_and(is_view);
                    }
                }
                Stmt::Assign { lhs, rhs, .. } => {
                    for (i, e) in lhs.iter().enumerate() {
                        if is_input(e) && !rhs.get(i).is_some_and(is_view) {
                            slots.fill(false);
                        }
                    }
                }
                Stmt::ShortVar(names, ..) if names.iter().any(|s| inputs.contains(&s.as_str())) => {
                    slots.fill(false)
                }
                Stmt::Var(specs)
                    if specs
                        .iter()
                        .flat_map(|s| &s.names)
                        .any(|s| inputs.contains(&s.as_str())) =>
                {
                    slots.fill(false)
                }
                Stmt::If {
                    init,
                    then_body,
                    else_body,
                    ..
                } => {
                    if init.is_some() {
                        slots.fill(false);
                    }
                    check(then_body, inputs, slots);
                    check(else_body, inputs, slots);
                }
                Stmt::For {
                    init, body, post, ..
                } => {
                    if let Some(s) = init {
                        check(std::slice::from_ref(s), inputs, slots);
                    }
                    check(body, inputs, slots);
                    if let Some(s) = post {
                        check(std::slice::from_ref(s), inputs, slots);
                    }
                }
                Stmt::Block(body, _) => check(body, inputs, slots),
                Stmt::ForRange { .. } => slots.fill(false),
                Stmt::Switch { cases, .. } => {
                    for c in cases {
                        check(&c.body, inputs, slots);
                    }
                }
                _ => {}
            }
        }
    }
    if slots.contains(&true) {
        if let Some(body) = &f.body {
            check(body, &inputs, &mut slots);
        } else {
            slots.fill(false);
        }
    }
    slots
}

impl GoCtx {
    pub(super) fn arg_bytes(&mut self, arg: &Expr) -> String {
        if let Expr::Call(callee, args, _) = arg {
            if let (Expr::Ident(n, _), [data]) = (callee.as_ref(), args.as_slice()) {
                if n == "string" && self.infer_expr_type(data).as_deref() == Some("Vec<u8>") {
                    return format!("{}.as_slice()", self.render_expr(data, None));
                }
            }
        }
        let ty = self.infer_expr_type(arg);
        let s = self.render_expr(arg, None);
        match ty.as_deref() {
            Some("str" | "String") => format!("({s}).as_bytes()"),
            Some("Vec<u8>" | "_GoString") => format!("({s}).as_slice()"),
            _ => s,
        }
    }

    pub(super) fn index_bound(&mut self, e: &Expr) -> String {
        match self.infer_expr_type(e) {
            Some(ty) if super::is_int_type(&ty) && ty != "usize" => {
                format!("({}).to_usize()", self.render_expr(e, Some(&ty)))
            }
            _ => self.render_expr(e, Some("usize")),
        }
    }

    pub(super) fn local_test_helper(&mut self, name: &str, value: &Expr) -> bool {
        let Expr::FuncLit {
            params,
            results,
            body,
            ..
        } = value
        else {
            return false;
        };
        if !results.is_empty()
            || !matches!(params.first().map(|p|&p.ty),Some(GoType::Ptr(t)) if matches!(t.as_ref(),GoType::Named(n) if n=="testing.T"))
        {
            return false;
        }
        let mut scope = std::collections::BTreeMap::new();
        let mut sig = Vec::new();
        let mut args = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = map_go_type(&p.ty);
            let n = safe_ident(&p.name);
            scope.insert(n.clone(), t.clone());
            if i > 0 {
                args.push(format!("{n}: {t}"));
            }
            sig.push(t);
        }
        let name = safe_ident(name);
        let key = format!("closure:{}:{name}", value.line());
        self.fn_param_types.insert(key.clone(), sig);
        self.bind_local(&name, format!("_GoTestHelper:{key}"));
        self.em
            .writeln(&format!("let {name} = |{}| {{", args.join(", ")));
        self.em.indent += 1;
        self.local_types.push(scope);
        let old = std::mem::take(&mut self.results);
        let result = std::mem::take(&mut self.in_result_fn);
        self.emit_stmts(body);
        self.results = old;
        self.in_result_fn = result;
        self.local_types.pop();
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }
}

pub(super) const EQUAL: &str = "
fn _go_equal(a: [u8], b: [u8]) -> bool {
    if a.len() != b.len() { return false }
    for i in 0usize..a.len() { if a[i] != b[i] { return false } }
    true
}
";

// A tuple loan is conservative in Slime. For prefix-only functions such
// as paired suffix removal we can consume both loans before rebinding,
// then take the exact same prefixes from the original byte sequences.
pub(super) fn prefix_results(f: &FuncDecl, results: &[String]) -> bool {
    if results.iter().filter(|t| t.as_str() == "[u8]").count() < 2 {
        return false;
    }
    let names = results
        .iter()
        .enumerate()
        .filter(|(_, t)| t.as_str() == "[u8]")
        .map(|(i, _)| f.params.get(i).map(|p| (i, p.name.as_str())))
        .collect::<Option<Vec<_>>>();
    fn valid(stmts: &[Stmt], names: &[(usize, &str)]) -> bool {
        let is_name = |n: &str| names.iter().any(|(_, s)| n == *s);
        stmts.iter().all(|st| match st {
            Stmt::Return(values, _) => names
                .iter()
                .all(|(i, n)| matches!(values.get(*i),Some(Expr::Ident(v,_)) if v==n)),
            Stmt::Assign { lhs, rhs, .. } => lhs.iter().enumerate().all(|(i, l)| {
                let Expr::Ident(n, _) = l else { return false };
                if !is_name(n) {
                    return true;
                }
                let Some(Expr::Slice(base, None, _, _, _)) = rhs.get(i) else {
                    return false;
                };
                matches!(base.as_ref(), Expr::Ident(v, _) if v==n)
            }),
            Stmt::ShortVar(ns, _, _) => !ns.iter().any(|s| is_name(s)),
            Stmt::Var(specs) => !specs.iter().flat_map(|s| &s.names).any(|s| is_name(s)),
            Stmt::If {
                init: None,
                then_body,
                else_body,
                ..
            } => valid(then_body, names) && valid(else_body, names),
            Stmt::For {
                init, post, body, ..
            } => {
                init.iter()
                    .chain(post)
                    .all(|s| valid(std::slice::from_ref(s), names))
                    && valid(body, names)
            }
            Stmt::IncDec(..) | Stmt::Break(_) | Stmt::Continue(_) => true,
            _ => false,
        })
    }
    names.is_some_and(|ns| f.body.as_ref().is_some_and(|body| valid(body, &ns)))
}

impl GoCtx {
    pub(super) fn rebind_prefixes(
        &mut self,
        names: &[String],
        declared: &[bool],
        call: &Expr,
        temps: &[String],
    ) -> bool {
        let Expr::Call(callee, args, _) = call else {
            return false;
        };
        let Expr::Ident(name, _) = callee.as_ref() else {
            return false;
        };
        let key = safe_ident(name);
        if !self.prefixes.contains(&key) || declared.contains(&true) {
            return false;
        }
        let types = &self.fn_ret_types[&key];
        if types.len() != names.len() {
            return false;
        }
        let borrowed = types.iter().map(|t| t == "[u8]").collect::<Vec<_>>();
        for (i, n) in names.iter().enumerate() {
            if borrowed[i] && !matches!(args.get(i),Some(Expr::Ident(a,_)) if safe_ident(a)==*n) {
                return false;
            }
        }
        let values = temps
            .iter()
            .enumerate()
            .map(|(i, t)| {
                if borrowed[i] {
                    format!("{t}.len()")
                } else {
                    t.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let slots = temps.join(", ");
        let s = self.render_expr(call, None);
        self.em.writeln(&format!(
            "let ({slots}) = {{ let ({slots}) = {s}; ({values}) }}"
        ));
        for (i, (n, t)) in names.iter().zip(temps).enumerate() {
            if borrowed[i] {
                self.em.writeln(&format!("{n} = {n}[0usize..{t}]"));
            } else if n != "_" {
                self.em.writeln(&format!("{n} = {t}"));
            }
        }
        true
    }
}
