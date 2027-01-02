//! Cohesive TS lowering helpers for class inheritance/constructors, discriminated-union
//! narrowing, array functional chains, Map/Set, Math, and String stdlib calls.

use super::*;

#[derive(Clone)]
pub(super) struct ClassInfo {
    pub extends: Option<String>,
    pub fields: Vec<(String, String)>,
    pub methods: Vec<FnDecl>,
}

impl TsCtx {
    pub(super) fn next_tmp(&mut self, tag: &str) -> String {
        let id = self.math_tmp_id;
        self.math_tmp_id += 1;
        format!("_ts_{tag}_{id}")
    }

    pub(super) fn flatten_class(&self, name: &str) -> (Vec<(String, String)>, Vec<FnDecl>) {
        let mut chain = Vec::new();
        let mut cur = Some(name.to_owned());
        let mut seen = BTreeSet::new();
        while let Some(c) = cur {
            if !seen.insert(c.clone()) {
                break;
            }
            if let Some(info) = self.class_defs.get(&c) {
                chain.push(info.clone());
                cur = info.extends.clone();
            } else {
                break;
            }
        }
        chain.reverse();
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut methods: Vec<FnDecl> = Vec::new();
        for info in chain {
            for (fk, fv) in info.fields {
                if let Some(existing) = fields.iter_mut().find(|(k, _)| *k == fk) {
                    existing.1 = fv;
                } else {
                    fields.push((fk, fv));
                }
            }
            for m in info.methods {
                if m.name == "constructor" {
                    continue;
                }
                if let Some(existing) = methods.iter_mut().find(|x| x.name == m.name) {
                    *existing = m;
                } else {
                    methods.push(m);
                }
            }
        }
        (fields, methods)
    }

    pub(super) fn emit_constructor(
        &mut self,
        class_name: &str,
        extends: Option<&str>,
        fields: &[(String, String)],
        ctor: &FnDecl,
    ) {
        let sname = safe_ident(class_name);
        self.em.enter_fn(format!("{sname}.constructor"));
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, sname.clone());
        let mut scope = BTreeMap::new();
        let mut params_out = Vec::new();
        for p in &ctor.params {
            if ts_type_is_dynamic(p.ty.as_deref()) {
                self.em
                    .diag("M_TS_ANY", ctor.line, format!("parameter `{}` uses `any`/`unknown`", p.name));
            }
            let pname = safe_ident(&p.name);
            let mapped = p
                .ty
                .as_deref()
                .map(map_ts_type)
                .unwrap_or_else(|| "f64".to_owned());
            scope.insert(pname.clone(), mapped.clone());
            params_out.push(format!("{pname}: {mapped}"));
        }
        self.em.writeln(&format!(
            "pub fn new({}) -> {sname} {{",
            params_out.join(", ")
        ));
        self.em.indent += 1;
        self.local_types.push(scope);
        let init_fields: Vec<String> = fields
            .iter()
            .map(|(fk, fv)| format!("{}: {}", safe_ident(fk), ts_default_value(&map_ts_field_type(fv))))
            .collect();
        self.em.writeln(&format!(
            "let mut _ts_self = {sname} {{ {} }}",
            init_fields.join(", ")
        ));
        let prev_ctor = std::mem::replace(&mut self.in_ctor, true);
        for st in &ctor.body {
            if let Stmt::Expr(Expr::Call(callee, args, _), _) = st {
                if matches!(callee.as_ref(), Expr::Ident(n, _) if n == "super") {
                    if let Some(parent_name) = extends {
                        self.emit_super_ctor(parent_name, args);
                        continue;
                    }
                }
            }
            self.emit_stmt(st);
        }
        self.in_ctor = prev_ctor;
        self.em.writeln("_ts_self");
        self.local_types.pop();
        self.cur_ret_ty = prev_ret;
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        self.em.exit_fn(ctor.line, false);
    }

    fn emit_super_ctor(&mut self, parent_name: &str, args: &[Expr]) {
        let Some(pinfo) = self.class_defs.get(parent_name).cloned() else {
            return;
        };
        let Some(pctor) = pinfo.methods.iter().find(|m| m.name == "constructor") else {
            return;
        };
        let mut arg_binds = Vec::new();
        for (i, p) in pctor.params.iter().enumerate() {
            if let Some(a) = args.get(i) {
                let pname = safe_ident(&p.name);
                let val = self.render_expr(a, p.ty.as_deref().map(map_ts_type).as_deref());
                arg_binds.push((pname, val));
            }
        }
        let mut sub_scope = BTreeMap::new();
        for (pname, val) in arg_binds {
            let tmp = self.next_tmp("sup");
            self.em.writeln(&format!("let {tmp} = {val}"));
            sub_scope.insert(pname, tmp);
        }
        for st in &pctor.body {
            if let Stmt::Expr(Expr::Binary("=", lhs, rhs, _), _) = st {
                let ls = self.render_expr(lhs, None);
                let l_ty = self.infer_type(lhs);
                let rs = match rhs.as_ref() {
                    Expr::Ident(n, _) => {
                        let mapped = sub_scope
                            .get(&safe_ident(n))
                            .cloned()
                            .unwrap_or_else(|| self.render_expr(rhs, l_ty.as_deref()));
                        if l_ty.as_deref() == Some("String") && !mapped.starts_with("String.from(") {
                            format!("String.from({mapped})")
                        } else {
                            mapped
                        }
                    }
                    other => self.render_expr(other, l_ty.as_deref()),
                };
                self.em.writeln(&format!("{ls} = {rs}"));
            } else {
                self.emit_stmt(st);
            }
        }
    }

    pub(super) fn try_emit_union_switch(&mut self, expr: &Expr, cases: &[crate::ts::ast::SwitchCase], line: usize) -> bool {
        let Expr::Member { base, field, optional: false, .. } = expr else {
            return false;
        };
        let Expr::Ident(var_name, _) = base.as_ref() else {
            return false;
        };
        let Some(u_ty) = self.lookup_type(&safe_ident(var_name)) else {
            return false;
        };
        let Some((tag_field, variants)) = self.union_defs.get(&u_ty).cloned() else {
            return false;
        };
        if field != &tag_field {
            return false;
        }
        self.em.flush_comments_before(line);
        self.em.writeln(&format!("match {} {{", safe_ident(var_name)));
        self.em.indent += 1;
        let mut covered = BTreeSet::new();
        let mut has_default = false;
        for c in cases {
            if let Some(Expr::Str(tag, _)) = &c.expr {
                let Some((_, vfields)) = variants.iter().find(|(t, _)| t == tag) else {
                    continue;
                };
                covered.insert(tag.clone());
                let field_names: Vec<String> = vfields.iter().map(|(fk, _)| safe_ident(fk)).collect();
                let pat = if field_names.is_empty() {
                    format!("{u_ty}.{}", safe_ident(tag))
                } else {
                    format!("{u_ty}.{} {{ {} }}", safe_ident(tag), field_names.join(", "))
                };
                self.em.writeln(&format!("{pat} => {{"));
                self.em.indent += 1;
                let prev = self.narrowed_union.insert(
                    safe_ident(var_name),
                    field_names.iter().cloned().collect(),
                );
                for cs in &c.body {
                    if matches!(cs, Stmt::Break(_)) {
                        continue;
                    }
                    self.emit_stmt(cs);
                }
                if let Some(old) = prev {
                    self.narrowed_union.insert(safe_ident(var_name), old);
                } else {
                    self.narrowed_union.remove(&safe_ident(var_name));
                }
                self.em.indent -= 1;
                self.em.writeln("},");
            } else if c.expr.is_none() {
                has_default = true;
                self.em.writeln("_ => {");
                self.em.indent += 1;
                for cs in &c.body {
                    if matches!(cs, Stmt::Break(_)) {
                        continue;
                    }
                    self.emit_stmt(cs);
                }
                self.em.indent -= 1;
                self.em.writeln("},");
            }
        }
        if !has_default && covered.len() < variants.len() {
            self.em.writeln("_ => {},");
        }
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }

    pub(super) fn try_emit_union_if(
        &mut self,
        cond: &Expr,
        then_s: &Stmt,
        else_s: Option<&Stmt>,
        line: usize,
    ) -> bool {
        let Expr::Binary("===" | "==", lhs, rhs, _) = cond else {
            return false;
        };
        let (Expr::Member { base, field, optional: false, .. }, Expr::Str(tag, _)) =
            (lhs.as_ref(), rhs.as_ref())
        else {
            return false;
        };
        let Expr::Ident(var_name, _) = base.as_ref() else {
            return false;
        };
        let Some(u_ty) = self.lookup_type(&safe_ident(var_name)) else {
            return false;
        };
        let Some((tag_field, variants)) = self.union_defs.get(&u_ty).cloned() else {
            return false;
        };
        if field != &tag_field {
            return false;
        }
        let Some((_, vfields)) = variants.iter().find(|(t, _)| t == tag) else {
            return false;
        };
        self.em.flush_comments_before(line);
        let field_names: Vec<String> = vfields.iter().map(|(fk, _)| safe_ident(fk)).collect();
        let pat = if field_names.is_empty() {
            format!("{u_ty}.{}", safe_ident(tag))
        } else {
            format!("{u_ty}.{} {{ {} }}", safe_ident(tag), field_names.join(", "))
        };
        self.em.writeln(&format!("match {} {{", safe_ident(var_name)));
        self.em.indent += 1;
        self.em.writeln(&format!("{pat} => {{"));
        self.em.indent += 1;
        let prev = self.narrowed_union.insert(
            safe_ident(var_name),
            field_names.iter().cloned().collect(),
        );
        self.emit_stmt_body(then_s);
        if let Some(old) = prev {
            self.narrowed_union.insert(safe_ident(var_name), old);
        } else {
            self.narrowed_union.remove(&safe_ident(var_name));
        }
        self.em.indent -= 1;
        self.em.writeln("},");
        self.em.writeln("_ => {");
        self.em.indent += 1;
        if let Some(el) = else_s {
            self.emit_stmt_body(el);
        }
        self.em.indent -= 1;
        self.em.writeln("},");
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }

    pub(super) fn try_render_method_call(
        &mut self,
        base: &Expr,
        field: &str,
        args: &[Expr],
        expected_ty: Option<&str>,
    ) -> Option<String> {
        let bty = self.infer_type(base);
        let is_map = bty.as_deref().is_some_and(|t| t.starts_with("Map<"));
        let is_set = bty.as_deref().is_some_and(|t| t.starts_with("Set<"));
        let is_vec = bty.as_deref().is_some_and(|t| t.starts_with("Vec<"));
        let is_str = matches!(bty.as_deref(), Some("str" | "String"));

        if is_map {
            let b = self.render_expr(base, None);
            return match (field, args) {
                ("set", [k, v]) => Some(format!(
                    "{b}.insert({}, {})",
                    self.render_expr(k, None),
                    self.render_expr(v, None)
                )),
                ("get", [k]) => Some(format!("{b}.get({})", self.render_expr(k, None))),
                ("has", [k]) => Some(format!("{b}.contains_key({})", self.render_expr(k, None))),
                ("delete", [k]) => Some(format!("let _ = {b}.remove({})", self.render_expr(k, None))),
                ("clear", []) => Some(format!("{b}.clear()")),
                _ => None,
            };
        }
        if is_set {
            let b = self.render_expr(base, None);
            return match (field, args) {
                ("add", [v]) => Some(format!("{b}.insert({})", self.render_expr(v, None))),
                ("has", [v]) => Some(format!("{b}.contains({})", self.render_expr(v, None))),
                ("delete", [v]) => Some(format!("let _ = {b}.remove({})", self.render_expr(v, None))),
                ("clear", []) => Some(format!("{b}.clear()")),
                _ => None,
            };
        }
        if is_str || matches!(field, "trim" | "trimStart" | "trimEnd" | "toLowerCase" | "toUpperCase" | "startsWith" | "endsWith" | "repeat") {
            match (field, args) {
                ("trim", []) => return Some(format!("({}).trim()", self.render_expr(base, None))),
                ("trimStart", []) => return Some(format!("({}).trim_start()", self.render_expr(base, None))),
                ("trimEnd", []) => return Some(format!("({}).trim_end()", self.render_expr(base, None))),
                ("toLowerCase", []) => return Some(format!("({}).to_lowercase()", self.render_expr(base, None))),
                ("toUpperCase", []) => return Some(format!("({}).to_uppercase()", self.render_expr(base, None))),
                ("startsWith", [p]) => return Some(format!("({}).starts_with({})", self.render_expr(base, None), self.render_expr(p, Some("str")))),
                ("endsWith", [p]) => return Some(format!("({}).ends_with({})", self.render_expr(base, None), self.render_expr(p, Some("str")))),
                ("includes", [sub]) if is_str => return Some(format!("({}).contains({})", self.render_expr(base, None), self.render_expr(sub, Some("str")))),
                ("indexOf", [sub]) if is_str => {
                    return Some(format!(
                        "match ({}).find({}) {{ Some(_ts_i) => _ts_i.to_f64(), None => -1.0 }}",
                        self.render_expr(base, None),
                        self.render_expr(sub, Some("str"))
                    ));
                }
                ("repeat", [n]) => return Some(format!("({}).repeat(({}).to_usize())", self.render_expr(base, None), self.render_expr(n, Some("f64")))),
                ("split", [sep]) if is_str => return Some(format!("({}).split({})", self.render_expr(base, None), self.render_expr(sep, Some("str")))),
                _ => {}
            }
        }
        if is_vec || matches!(field, "map" | "filter" | "reduce" | "find" | "some" | "every" | "forEach") {
            return self.try_render_array_chain(base, field, args, expected_ty);
        }
        None
    }

    fn try_render_array_chain(
        &mut self,
        base: &Expr,
        field: &str,
        args: &[Expr],
        _expected_ty: Option<&str>,
    ) -> Option<String> {
        let src = self.render_expr(base, None);
        match (field, args) {
            ("includes", [needle]) => {
                let x = self.next_tmp("x");
                let r = self.next_tmp("inc");
                let v = self.render_expr(needle, None);
                Some(format!(
                    "{{ let mut {r} = false; for {x} in {src} {{ if {x} == {v} {{ {r} = true; break }} }}; {r} }}"
                ))
            }
            ("indexOf", [needle]) => {
                let i = self.next_tmp("i");
                let s = self.next_tmp("s");
                let r = self.next_tmp("idx");
                let v = self.render_expr(needle, None);
                Some(format!(
                    "{{ let {s} = {src}; let mut {r} = -1.0; for {i} in 0usize..{s}.len() {{ if {s}[{i}] == {v} {{ {r} = {i}.to_f64(); break }} }}; {r} }}"
                ))
            }
            ("map", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let res = self.next_tmp("map");
                let expr = self.inline_arrow_expr(body, &params[0], &p)?;
                Some(format!(
                    "{{ let mut {res} = Vec.new(); for {p} in {src} {{ {res}.push({expr}) }}; {res} }}"
                ))
            }
            ("filter", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let res = self.next_tmp("flt");
                let expr = self.inline_arrow_expr(body, &params[0], &p)?;
                Some(format!(
                    "{{ let mut {res} = Vec.new(); for {p} in {src} {{ if {expr} {{ {res}.push({p}) }} }}; {res} }}"
                ))
            }
            ("reduce", [Expr::Arrow { params, body, .. }, init]) if params.len() >= 2 => {
                let acc_p = safe_ident(&params[0].name);
                let item_p = safe_ident(&params[1].name);
                let acc_ty = params[0].ty.as_deref().map(map_ts_type);
                let init_s = self.render_expr(init, acc_ty.as_deref());
                let mut scope = BTreeMap::new();
                if let Some(t) = &acc_ty {
                    scope.insert(acc_p.clone(), t.clone());
                }
                if let Some(t) = params[1].ty.as_deref().map(map_ts_type) {
                    scope.insert(item_p.clone(), t);
                }
                let expr = self.inline_arrow_with_scope(body, scope)?;
                Some(format!(
                    "{{ let mut {acc_p} = {init_s}; for {item_p} in {src} {{ {acc_p} = {expr} }}; {acc_p} }}"
                ))
            }
            ("find", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let res = self.next_tmp("fnd");
                let expr = self.inline_arrow_expr(body, &params[0], &p)?;
                Some(format!(
                    "{{ let mut {res} = None; for {p} in {src} {{ if {expr} {{ {res} = Some({p}); break }} }}; {res} }}"
                ))
            }
            ("some", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let res = self.next_tmp("any");
                let expr = self.inline_arrow_expr(body, &params[0], &p)?;
                Some(format!(
                    "{{ let mut {res} = false; for {p} in {src} {{ if {expr} {{ {res} = true; break }} }}; {res} }}"
                ))
            }
            ("every", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let res = self.next_tmp("all");
                let expr = self.inline_arrow_expr(body, &params[0], &p)?;
                Some(format!(
                    "{{ let mut {res} = true; for {p} in {src} {{ if !({expr}) {{ {res} = false; break }} }}; {res} }}"
                ))
            }
            ("forEach", [Expr::Arrow { params, body, .. }]) if !params.is_empty() => {
                let p = safe_ident(&params[0].name);
                let mut scope = BTreeMap::new();
                if let Some(t) = params[0].ty.as_deref().map(map_ts_type) {
                    scope.insert(p.clone(), t);
                }
                self.local_types.push(scope);
                let mut out = format!("for {p} in {src} {{ ");
                let mut sub_em = PortEmitter::new(Vec::new(), 64);
                std::mem::swap(&mut self.em, &mut sub_em);
                for st in body {
                    self.emit_stmt(st);
                }
                std::mem::swap(&mut self.em, &mut sub_em);
                self.local_types.pop();
                self.em.uses_trusted |= sub_em.uses_trusted;
                self.em.capabilities.extend(sub_em.capabilities);
                for d in sub_em.diagnostics {
                    self.em.diag(&d.code, d.line, d.message);
                }
                let bs = sub_em
                    .out
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("; ");
                out.push_str(&bs);
                out.push_str(" }");
                Some(out)
            }
            ("join", [sep]) => {
                let sep_s = self.render_expr(sep, Some("str"));
                let out = self.next_tmp("jn");
                let i = self.next_tmp("ji");
                let s = self.next_tmp("js");
                Some(format!(
                    "{{ let {s} = {src}; let mut {out} = String.new(); for {i} in 0usize..{s}.len() {{ if {i} > 0usize {{ {out}.push_str({sep_s}) }}; {out}.push_str({s}[{i}]) }}; {out} }}"
                ))
            }
            _ => None,
        }
    }

    fn inline_arrow_expr(&mut self, body: &[Stmt], param: &crate::ts::ast::Param, pname: &str) -> Option<String> {
        let mut scope = BTreeMap::new();
        if let Some(t) = param.ty.as_deref().map(map_ts_type) {
            scope.insert(pname.to_owned(), t);
        }
        self.inline_arrow_with_scope(body, scope)
    }

    fn inline_arrow_with_scope(&mut self, body: &[Stmt], scope: BTreeMap<String, String>) -> Option<String> {
        let [Stmt::Return(Some(expr), _) | Stmt::Expr(expr, _)] = body else {
            return None;
        };
        self.local_types.push(scope);
        let rendered = self.render_expr(expr, None);
        self.local_types.pop();
        Some(rendered)
    }
}

pub(super) fn format_ts_type_params(params: &[String]) -> String {
    if params.is_empty() {
        String::new()
    } else {
        format!("<{}>", params.iter().map(|p| safe_ident(p)).collect::<Vec<_>>().join(", "))
    }
}

pub(super) fn ts_default_value(ty: &str) -> String {
    match ty {
        "bool" => "false".to_owned(),
        "i64" => "0i64".to_owned(),
        "i32" => "0i32".to_owned(),
        "u32" => "0u32".to_owned(),
        "u64" => "0u64".to_owned(),
        "f32" => "0.0f32".to_owned(),
        "f64" => "0.0".to_owned(),
        "str" => "\"\"".to_owned(),
        "String" => "String.new()".to_owned(),
        t if t.starts_with("Option<") => "None".to_owned(),
        t if t.starts_with("Vec<") => "Vec.new()".to_owned(),
        t if t.starts_with("Map<") => "Map.new()".to_owned(),
        t if t.starts_with("Set<") => "Set.new()".to_owned(),
        _ => "0.0".to_owned(),
    }
}
