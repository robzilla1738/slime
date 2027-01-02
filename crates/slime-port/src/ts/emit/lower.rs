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
                .or_else(|| p.default.as_ref().and_then(|d| self.infer_type(d)))
                .unwrap_or_else(|| "f64".to_owned());
            let final_ty = if p.optional && !mapped.starts_with("Option<") {
                format!("Option<{mapped}>")
            } else {
                mapped
            };
            scope.insert(pname.clone(), final_ty.clone());
            params_out.push(format!("{pname}: {final_ty}"));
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
            if let Stmt::Expr(Expr::Call(callee, args, false, _), _) = st {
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
                let pty = p.ty.as_deref().map(map_ts_type);
                let val = self.render_expr(a, pty.as_deref());
                arg_binds.push((pname, pty, val));
            }
        }
        let mut sub_scope = BTreeMap::new();
        let mut sup_types = BTreeMap::new();
        for (pname, pty, val) in arg_binds {
            let tmp = self.next_tmp("sup");
            self.em.writeln(&format!("let {tmp} = {val}"));
            if let Some(t) = pty {
                sup_types.insert(tmp.clone(), t);
            }
            sub_scope.insert(pname, tmp);
        }
        self.local_types.push(sup_types);
        let rewritten_body = subst_ts_block(&pctor.body, &mut sub_scope);
        for st in &rewritten_body {
            if let Stmt::Expr(Expr::Binary("=", lhs, rhs, _), _) = st {
                let ls = self.render_expr(lhs, None);
                let l_ty = self.infer_type(lhs);
                let rs = self.render_expr(rhs, l_ty.as_deref());
                self.em.writeln(&format!("{ls} = {rs}"));
            } else {
                self.emit_stmt(st);
            }
        }
        self.local_types.pop();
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
        if matches!(base, Expr::Ident(n, _) if n == "Object") {
            match (field, args) {
                ("keys", [obj]) => {
                    let raw = self.infer_type(obj)?;
                    let oty = self.type_alias_map.get(base_type_name(&raw)).cloned().unwrap_or(raw);
                    if oty.starts_with("Map<") {
                        let o = self.render_expr(obj, None);
                        let ks = self.next_tmp("keys");
                        let k = self.next_tmp("k");
                        return Some(format!("{{ let mut {ks} = Vec.new(); for ({k}, _) in {o} {{ {ks}.push({k}) }}; {ks} }}"));
                    }
                    if let Some(shape) = self.struct_shapes.get(&oty) {
                        let names: Vec<String> = shape
                            .iter()
                            .map(|(fk, _)| escape_slime_string(fk))
                            .collect();
                        return Some(format!("[{}]", names.join(", ")));
                    }
                }
                ("values", [obj]) => {
                    let raw = self.infer_type(obj)?;
                    let oty = self.type_alias_map.get(base_type_name(&raw)).cloned().unwrap_or(raw);
                    if oty.starts_with("Map<") {
                        let o = self.render_expr(obj, None);
                        let vs = self.next_tmp("vals");
                        let v = self.next_tmp("v");
                        return Some(format!("{{ let mut {vs} = Vec.new(); for (_, {v}) in {o} {{ {vs}.push({v}) }}; {vs} }}"));
                    }
                }
                ("entries", [obj]) => {
                    let raw = self.infer_type(obj)?;
                    let oty = self.type_alias_map.get(base_type_name(&raw)).cloned().unwrap_or(raw);
                    if oty.starts_with("Map<") {
                        let o = self.render_expr(obj, None);
                        let es = self.next_tmp("ents");
                        let k = self.next_tmp("k");
                        let v = self.next_tmp("v");
                        return Some(format!("{{ let mut {es} = Vec.new(); for ({k}, {v}) in {o} {{ {es}.push(({k}, {v})) }}; {es} }}"));
                    }
                }
                ("is", [a, b]) => {
                    let ta = self.infer_type(a);
                    let ra = self.render_expr(a, None);
                    let rb = self.render_expr(b, None);
                    if matches!(ta.as_deref(), Some("f64")) {
                        let x = self.next_tmp("oa");
                        let y = self.next_tmp("ob");
                        return Some(format!(
                            "{{ let {x} = {ra}; let {y} = {rb}; if !({x} == {x}) {{ !({y} == {y}) }} else if {x} == 0.0 && {y} == 0.0 {{ (1.0 / {x}) == (1.0 / {y}) }} else {{ {x} == {y} }} }}"
                        ));
                    }
                    return Some(format!("({ra}) == ({rb})"));
                }
                _ => {}
            }
        }
        if matches!(base, Expr::Ident(n, _) if n == "Array") && field == "isArray" {
            if let [arg] = args {
                if let Some(aty) = self.infer_type(arg) {
                    if aty.starts_with("Vec<") {
                        return Some("true".to_owned());
                    }
                    if matches!(aty.as_str(), "f64" | "i64" | "i32" | "u32" | "u64" | "f32" | "bool" | "str" | "String" | "()")
                        || aty.starts_with("Map<")
                        || aty.starts_with("Set<")
                        || aty.starts_with("fn(")
                        || self.struct_shapes.contains_key(&aty)
                        || self.union_defs.contains_key(&aty)
                    {
                        return Some("false".to_owned());
                    }
                }
            }
        }
        if matches!(base, Expr::Ident(n, _) if n == "Number") {
            if let [arg] = args {
                match field {
                    "isNaN" => {
                        let a = self.render_expr(arg, Some("f64"));
                        let t = self.next_tmp("nan");
                        return Some(format!("{{ let {t} = {a}; !({t} == {t}) }}"));
                    }
                    "isFinite" => {
                        let a = self.render_expr(arg, Some("f64"));
                        let t = self.next_tmp("fin");
                        return Some(format!("{{ let {t} = {a}; ({t} - {t}) == 0.0 }}"));
                    }
                    "isInteger" => {
                        let a = self.render_expr(arg, Some("f64"));
                        let t = self.next_tmp("int");
                        return Some(format!("{{ let {t} = {a}; ({t} - {t}) == 0.0 && {t}.floor() == {t} }}"));
                    }
                    _ => {}
                }
            }
        }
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
                ("repeat", [n]) => return Some(format!("({}).repeat(({}).trunc_i32().to_usize())", self.render_expr(base, None), self.render_expr(n, Some("f64")))),
                ("split", [sep]) if is_str => return Some(format!("({}).split({})", self.render_expr(base, None), self.render_expr(sep, Some("str")))),
                ("slice", [start]) if is_str => {
                    let s = self.next_tmp("sl");
                    let a = self.render_expr(base, None);
                    let st = self.render_expr(start, Some("f64"));
                    let n = self.next_tmp("sln");
                    let i = self.next_tmp("sli");
                    return Some(format!(
                        "{{ let {s} = {a}; let {n} = {s}.len().to_f64(); let {i} = ({st}).trunc_i32().to_f64(); let _ts_lo = if {i} < 0.0 {{ let _x = {n} + {i}; if _x < 0.0 {{ 0usize }} else {{ _x.trunc_i32().to_usize() }} }} else if {i} > {n} {{ {s}.len() }} else {{ {i}.trunc_i32().to_usize() }}; {s}[_ts_lo..{s}.len()] }}"
                    ));
                }
                ("slice", [start, end]) if is_str => {
                    let s = self.next_tmp("sl");
                    let a = self.render_expr(base, None);
                    let st = self.render_expr(start, Some("f64"));
                    let en = self.render_expr(end, Some("f64"));
                    let n = self.next_tmp("sln");
                    return Some(format!(
                        "{{ let {s} = {a}; let {n} = {s}.len().to_f64(); let _a = {st}; let _b = {en}; let _ts_lo = if _a < 0.0 {{ let _x = {n} + _a; if _x < 0.0 {{ 0usize }} else {{ _x.trunc_i32().to_usize() }} }} else if _a > {n} {{ {s}.len() }} else {{ _a.trunc_i32().to_usize() }}; let _ts_hi = if _b < 0.0 {{ let _x = {n} + _b; if _x < 0.0 {{ 0usize }} else {{ _x.trunc_i32().to_usize() }} }} else if _b > {n} {{ {s}.len() }} else {{ _b.trunc_i32().to_usize() }}; if _ts_hi <= _ts_lo {{ \"\" }} else {{ {s}[_ts_lo.._ts_hi] }} }}"
                    ));
                }
                ("charCodeAt", [idx]) if is_str => {
                    let a = self.render_expr(base, None);
                    let i = self.render_expr(idx, Some("f64"));
                    let s = self.next_tmp("cc");
                    let k = self.next_tmp("ci");
                    return Some(format!(
                        "{{ let {s} = ({a}).as_bytes(); let {k} = ({i}).trunc_i32().to_usize(); if {k} < {s}.len() {{ {s}[{k}].to_f64() }} else {{ 0.0 / 0.0 }} }}"
                    ));
                }
                ("replaceAll", [from, to]) if is_str => {
                    return Some(format!(
                        "({}).replace({}, {})",
                        self.render_expr(base, None),
                        self.render_expr(from, Some("str")),
                        self.render_expr(to, Some("str"))
                    ));
                }
                _ => {}
            }
        }
        if is_vec {
            let b = self.render_expr(base, None);
            match (field, args) {
                ("push", [v]) => return Some(format!("{b}.push({})", self.render_expr(v, None))),
                ("pop", []) => return Some(format!("{b}.pop()")),
                _ => {}
            }
        }
        if is_vec || matches!(field, "map" | "filter" | "reduce" | "find" | "some" | "every" | "forEach") {
            return self.try_render_array_chain(base, field, args, expected_ty);
        }
        None
    }

    pub(super) fn try_render_optional_method_call(
        &mut self,
        base: &Expr,
        field: &str,
        args: &[Expr],
    ) -> Option<String> {
        let bty = self.infer_type(base)?;
        let is_opt = bty.starts_with("Option<") && bty.ends_with('>');
        let inner = if is_opt {
            bty.strip_prefix("Option<")?.strip_suffix('>')?.to_owned()
        } else if bty != "Any" {
            bty
        } else {
            return None;
        };
        let tmp = self.next_tmp("opt");
        let tmp_expr = if is_opt {
            Expr::Ident(tmp.clone(), base.line())
        } else {
            base.clone()
        };
        let mut scope = BTreeMap::new();
        if is_opt {
            scope.insert(tmp.clone(), inner.clone());
        }
        self.local_types.push(scope);
        let call_opt = self.try_render_method_call(&tmp_expr, field, args, None).or_else(|| {
            if self.method_ret_types.contains_key(&(base_type_name(&inner).to_owned(), safe_ident(field))) {
                let recv = if is_opt { tmp.clone() } else { self.render_expr(base, None) };
                let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                Some(format!("{recv}.{}({})", safe_ident(field), rendered.join(", ")))
            } else {
                None
            }
        });
        let ret_ty = call_opt.as_ref().and_then(|_| {
            self.infer_type(&Expr::Call(
                Box::new(Expr::Member {
                    base: Box::new(tmp_expr),
                    field: field.to_owned(),
                    optional: false,
                    line: base.line(),
                }),
                args.to_vec(),
                false,
                base.line(),
            ))
        });
        self.local_types.pop();
        let call_s = call_opt?;
        if !is_opt {
            return if ret_ty.as_deref().is_some_and(|t| t.starts_with("Option<")) {
                Some(call_s)
            } else {
                Some(format!("Some({call_s})"))
            };
        }
        let b = self.render_expr(base, None);
        let body = if ret_ty.as_deref().is_some_and(|t| t.starts_with("Option<")) {
            call_s
        } else {
            format!("Some({call_s})")
        };
        Some(format!("match {b} {{ Some({tmp}) => {body}, None => None }}"))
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

fn subst_ts_block(stmts: &[Stmt], map: &mut BTreeMap<String, String>) -> Vec<Stmt> {
    stmts.iter().map(|s| subst_ts_stmt(s, map)).collect()
}

fn subst_ts_stmt(stmt: &Stmt, map: &mut BTreeMap<String, String>) -> Stmt {
    match stmt {
        Stmt::ObjectBinding(fields, src, line) => {
            let new_src = subst_ts_expr(src, map);
            let new_fields = fields
                .iter()
                .map(|(k, d)| (k.clone(), d.as_ref().map(|e| subst_ts_expr(e, map))))
                .collect();
            for (k, _) in fields {
                map.remove(&safe_ident(k));
            }
            Stmt::ObjectBinding(new_fields, new_src, *line)
        }
        Stmt::ArrayBinding(names, src, line) => {
            let new_src = subst_ts_expr(src, map);
            for (n, _) in names {
                if let Some(name) = n {
                    map.remove(&safe_ident(name));
                }
            }
            Stmt::ArrayBinding(names.clone(), new_src, *line)
        }
        Stmt::Decls(ss) => Stmt::Decls(subst_ts_block(ss, map)),
        Stmt::Var { is_const, name, ty, init, line } => {
            let new_init = init.as_ref().map(|e| subst_ts_expr(e, map));
            map.remove(&safe_ident(name));
            Stmt::Var {
                is_const: *is_const,
                name: name.clone(),
                ty: ty.clone(),
                init: new_init,
                line: *line,
            }
        }
        Stmt::Block(ss, line) => {
            let mut inner = map.clone();
            Stmt::Block(subst_ts_block(ss, &mut inner), *line)
        }
        Stmt::If { cond, then_s, else_s, line } => {
            let new_cond = subst_ts_expr(cond, map);
            let mut then_map = map.clone();
            let mut else_map = map.clone();
            Stmt::If {
                cond: new_cond,
                then_s: Box::new(subst_ts_stmt(then_s, &mut then_map)),
                else_s: else_s.as_deref().map(|e| Box::new(subst_ts_stmt(e, &mut else_map))),
                line: *line,
            }
        }
        Stmt::While { cond, body, line } => {
            let new_cond = subst_ts_expr(cond, map);
            let mut inner = map.clone();
            Stmt::While {
                cond: new_cond,
                body: Box::new(subst_ts_stmt(body, &mut inner)),
                line: *line,
            }
        }
        Stmt::DoWhile { body, cond, line } => {
            let mut inner = map.clone();
            let new_body = Box::new(subst_ts_stmt(body, &mut inner));
            let new_cond = subst_ts_expr(cond, map);
            Stmt::DoWhile { body: new_body, cond: new_cond, line: *line }
        }
        Stmt::For { init, cond, step, body, line } => {
            let mut inner = map.clone();
            let new_init = init.as_deref().map(|s| Box::new(subst_ts_stmt(s, &mut inner)));
            let new_cond = cond.as_ref().map(|e| subst_ts_expr(e, &inner));
            let new_step = step.as_ref().map(|e| subst_ts_expr(e, &inner));
            let mut body_map = inner;
            let new_body = Box::new(subst_ts_stmt(body, &mut body_map));
            Stmt::For {
                init: new_init,
                cond: new_cond,
                step: new_step,
                body: new_body,
                line: *line,
            }
        }
        Stmt::ForEach { is_in, var, iter, body, line } => {
            let new_iter = subst_ts_expr(iter, map);
            let mut inner = map.clone();
            inner.remove(&safe_ident(var));
            Stmt::ForEach {
                is_in: *is_in,
                var: var.clone(),
                iter: new_iter,
                body: Box::new(subst_ts_stmt(body, &mut inner)),
                line: *line,
            }
        }
        Stmt::Switch { expr, cases, line } => {
            let new_expr = subst_ts_expr(expr, map);
            let new_cases = cases
                .iter()
                .map(|c| {
                    let mut cmap = map.clone();
                    crate::ts::ast::SwitchCase {
                        expr: c.expr.as_ref().map(|e| subst_ts_expr(e, map)),
                        body: subst_ts_block(&c.body, &mut cmap),
                    }
                })
                .collect();
            Stmt::Switch { expr: new_expr, cases: new_cases, line: *line }
        }
        Stmt::Try { try_body, catch_var, catch_body, finally_body, line } => {
            let mut tmap = map.clone();
            let mut cmap = map.clone();
            if let Some(cv) = catch_var {
                cmap.remove(&safe_ident(cv));
            }
            let mut fmap = map.clone();
            Stmt::Try {
                try_body: subst_ts_block(try_body, &mut tmap),
                catch_var: catch_var.clone(),
                catch_body: subst_ts_block(catch_body, &mut cmap),
                finally_body: subst_ts_block(finally_body, &mut fmap),
                line: *line,
            }
        }
        Stmt::Throw(e, line) => Stmt::Throw(subst_ts_expr(e, map), *line),
        Stmt::Return(e, line) => Stmt::Return(e.as_ref().map(|x| subst_ts_expr(x, map)), *line),
        Stmt::Break(line) => Stmt::Break(*line),
        Stmt::Continue(line) => Stmt::Continue(*line),
        Stmt::Expr(e, line) => Stmt::Expr(subst_ts_expr(e, map), *line),
    }
}

fn subst_template_raw(raw: &str, map: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    let mut prev_non_ws: Option<char> = None;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' && i + 1 < chars.len() {
                i += 1;
                out.push(chars[i]);
            } else if ch == q {
                quote = None;
                prev_non_ws = Some(ch);
            }
            i += 1;
            continue;
        }
        if matches!(ch, '"' | '\'') {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            if prev_non_ws != Some('.') {
                if let Some(repl) = map.get(&safe_ident(&ident)) {
                    out.push_str(repl);
                } else {
                    out.push_str(&ident);
                }
            } else {
                out.push_str(&ident);
            }
            prev_non_ws = Some('a');
            continue;
        }
        if !ch.is_whitespace() {
            prev_non_ws = Some(ch);
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn subst_ts_expr(expr: &Expr, map: &BTreeMap<String, String>) -> Expr {
    match expr {
        Expr::Ident(n, line) => {
            if let Some(repl) = map.get(&safe_ident(n)) {
                Expr::Ident(repl.clone(), *line)
            } else {
                expr.clone()
            }
        }
        Expr::Array(es, line) => {
            Expr::Array(es.iter().map(|e| subst_ts_expr(e, map)).collect(), *line)
        }
        Expr::Object(ps, line) => {
            Expr::Object(ps.iter().map(|(k, v)| (k.clone(), subst_ts_expr(v, map))).collect(), *line)
        }
        Expr::Template(parts, line) => Expr::Template(
            parts
                .iter()
                .map(|p| match p {
                    TemplatePart::Text(t) => TemplatePart::Text(t.clone()),
                    TemplatePart::Expr(raw) => TemplatePart::Expr(subst_template_raw(raw, map)),
                })
                .collect(),
            *line,
        ),
        Expr::Arrow { is_async, params, ret_ty, body, line } => {
            let mut inner = map.clone();
            for p in params {
                inner.remove(&safe_ident(&p.name));
            }
            Expr::Arrow {
                is_async: *is_async,
                params: params.clone(),
                ret_ty: ret_ty.clone(),
                body: subst_ts_block(body, &mut inner),
                line: *line,
            }
        }
        Expr::Unary(op, inner, line) => {
            Expr::Unary(op, Box::new(subst_ts_expr(inner, map)), *line)
        }
        Expr::Postfix(op, inner, line) => {
            Expr::Postfix(op, Box::new(subst_ts_expr(inner, map)), *line)
        }
        Expr::Binary(op, l, r, line) => Expr::Binary(
            op,
            Box::new(subst_ts_expr(l, map)),
            Box::new(subst_ts_expr(r, map)),
            *line,
        ),
        Expr::Ternary(c, t, f, line) => Expr::Ternary(
            Box::new(subst_ts_expr(c, map)),
            Box::new(subst_ts_expr(t, map)),
            Box::new(subst_ts_expr(f, map)),
            *line,
        ),
        Expr::As(e, ty, line) => Expr::As(Box::new(subst_ts_expr(e, map)), ty.clone(), *line),
        Expr::Call(c, args, opt, line) => Expr::Call(
            Box::new(subst_ts_expr(c, map)),
            args.iter().map(|a| subst_ts_expr(a, map)).collect(),
            *opt,
            *line,
        ),
        Expr::New(c, targs, args, line) => Expr::New(
            Box::new(subst_ts_expr(c, map)),
            targs.clone(),
            args.iter().map(|a| subst_ts_expr(a, map)).collect(),
            *line,
        ),
        Expr::Index(b, i, opt, line) => Expr::Index(
            Box::new(subst_ts_expr(b, map)),
            Box::new(subst_ts_expr(i, map)),
            *opt,
            *line,
        ),
        Expr::Member { base, field, optional, line } => Expr::Member {
            base: Box::new(subst_ts_expr(base, map)),
            field: field.clone(),
            optional: *optional,
            line: *line,
        },
        other => other.clone(),
    }
}
