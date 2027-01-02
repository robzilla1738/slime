//! TypeScript-to-Slime emitter mapping interfaces/classes -> structs+impls,
//! discriminated unions -> enums, `test`/`it`/`assert` -> Slime tests, and flagging
//! `any`, `unknown`, `async`/`await`, regex, `try`/`catch`, and dynamic throws honestly.

use crate::common::{escape_slime_string, safe_ident, PortEmitter, SourceComment};
use crate::ts::ast::{Expr, FnDecl, Item, Stmt, TsFile};
use crate::ts::lex::TemplatePart;
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

mod checked;

struct TsCtx {
    plan: super::link::Plan,
    scope: checked::Scope,
    em: PortEmitter,
    /// Local variable simplified Slime types.
    local_types: Vec<BTreeMap<String, String>>,
    /// Function return types.
    fn_ret_types: BTreeMap<String, String>,
    /// Function parameter types.
    fn_param_types: BTreeMap<String, Vec<String>>,
    /// Which parameters of each function require `mut` at call sites.
    fn_mut_params: BTreeMap<String, Vec<bool>>,
    /// Mutated local bindings (for `let mut`).
    mut_locals: BTreeSet<String>,
    /// Active function return type.
    cur_ret_ty: String,
    /// Stack of `for`-loop step expressions emitted before `continue`.
    for_steps: Vec<Option<String>>,
    /// True inside a test file.
    in_test_file: bool,
    /// Monotonic counter for single-evaluation `Math.max`/`Math.min` temporaries.
    math_tmp_id: usize,
}

/// Emits a parsed `TsFile` into a `PortModule`.
pub fn emit_file(
    file: &TsFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
) -> PortModule {
    emit_linked(file,comments,capacity_hint,path_label,is_test_file,super::link::Plan::default())
}

pub(super) fn emit_linked(
    file: &TsFile, comments: Vec<SourceComment>, capacity_hint: usize,
    path_label: &str, is_test_file: bool, plan: super::link::Plan,
) -> PortModule {
    let comments_total = comments.len();
    let mut ctx = TsCtx {
        plan,
        scope: checked::Scope::default(),
        em: PortEmitter::new(comments, capacity_hint),
        local_types: vec![BTreeMap::new()],
        fn_ret_types: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        fn_mut_params: BTreeMap::new(),
        mut_locals: BTreeSet::new(),
        cur_ret_ty: "()".to_owned(),
        for_steps: Vec::new(),
        in_test_file: is_test_file,
        math_tmp_id: 0,
    };

    for item in &file.items {
        if let Item::Fn(f) = item {
            if f.signature { continue; }
            let fname = safe_ident(&f.name);
            let ret = if f.ret_ty.as_deref().map(map_ts_type).as_deref() == Some("str")
                && returns_template(&f.body)
            {
                "String".to_owned()
            } else {
                f.ret_ty
                    .as_deref()
                    .map(map_ts_type)
                    .unwrap_or_else(|| "()".to_owned())
            };
            ctx.fn_ret_types.insert(fname.clone(), ret);
            ctx.fn_mut_params
                .insert(fname.clone(), vec![false; f.params.len()]);
            ctx.fn_param_types.insert(
                fname,
                f.params
                    .iter()
                    .map(|p| {
                        p.ty.as_deref()
                            .map(map_ts_type)
                            .unwrap_or_else(|| "f64".to_owned())
                    })
                    .collect(),
            );
        }
    }
    loop {
        let mut changed = false;
        for item in &file.items {
            let Item::Fn(f) = item else { continue };
            if f.signature { continue; }
            let fname = safe_ident(&f.name);
            let mut_locals = collect_ts_mut_locals(&f.body, &ctx.fn_mut_params);
            let next: Vec<bool> = f
                .params
                .iter()
                .map(|p| {
                    let mapped = p.ty.as_deref().map(map_ts_type).unwrap_or_else(|| "f64".to_owned());
                    let is_coll = mapped.starts_with("Vec<") || mapped.starts_with("Map<");
                    is_coll && mut_locals.contains(&safe_ident(&p.name))
                })
                .collect();
            if ctx.fn_mut_params.get(&fname) != Some(&next) {
                ctx.fn_mut_params.insert(fname, next);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    if !ctx.plan.signatures.is_empty() {
        ctx.em.writeln("use crate.ts_values.{TsValue, TsFlag}");
    }
    if ctx.plan.regex {
        ctx.em.writeln("use crate.ts_values.TsGroups");
    }
    for item in &file.items {
        ctx.emit_item(item, path_label);
    }
    ctx.em.flush_remaining_comments();

    PortModule {
        lang: SourceLang::TypeScript,
        source_path: path_label.to_owned(),
        slime_source: ctx.em.out,
        comments_total,
        comments_emitted: ctx.em.comments_emitted,
        uses_trusted: ctx.em.uses_trusted,
        capabilities: ctx.em.capabilities,
        result_conversions: ctx.em.result_conversions,
        functions: ctx.em.fn_records,
        diagnostics: ctx.em.diagnostics,
        obligations: ctx.em.obligations,
    }
}

fn map_ts_type(raw: &str) -> String {
    let t = raw.trim();
    if let Some(inner) = t.strip_suffix("[]") {
        return format!("Vec<{}>", map_ts_type(inner));
    }
    if let Some(inner) = t.strip_prefix("Array<").and_then(|s| s.strip_suffix('>')) {
        return format!("Vec<{}>", map_ts_type(inner));
    }
    if let Some(inner) = t.strip_prefix("ReadonlyArray<").and_then(|s| s.strip_suffix('>')) {
        return format!("Vec<{}>", map_ts_type(inner));
    }
    if t.contains('|') {
        let parts: Vec<&str> = t.split('|').map(str::trim).collect();
        let non_null: Vec<&str> = parts
            .iter()
            .copied()
            .filter(|p| !matches!(*p, "null" | "undefined"))
            .collect();
        if non_null.len() == 1 && parts.len() > 1 {
            return format!("Option<{}>", map_ts_type(non_null[0]));
        }
    }
    match t {
        "number" => "f64".to_owned(),
        "bigint" => "i64".to_owned(),
        "boolean" => "bool".to_owned(),
        "string" => "str".to_owned(),
        "void" | "undefined" | "never" => "()".to_owned(),
        "Uint8Array" => "Vec<u8>".to_owned(),
        "Int32Array" => "Vec<i32>".to_owned(),
        "Uint32Array" => "Vec<u32>".to_owned(),
        "Float32Array" => "Vec<f32>".to_owned(),
        "Float64Array" => "Vec<f64>".to_owned(),
        "any" | "unknown" => "Any".to_owned(),
        other => {
            if let Some((head, rest)) = other.split_once('<') {
                if let Some(inner) = rest.strip_suffix('>') {
                    let args: Vec<String> = inner.split(',').map(map_ts_type).collect();
                    return format!("{}<{}>", safe_ident(head), args.join(", "));
                }
            }
            safe_ident(other)
        }
    }
}

fn ts_type_is_dynamic(raw: Option<&str>) -> bool {
    raw.is_some_and(|t| {
        t.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| matches!(tok, "any" | "unknown"))
    })
}

impl TsCtx {
    fn emit_item(&mut self, item: &Item, path_label: &str) {
        match item {
            Item::Import(summary, line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln(&format!("// ts import {summary}"));
            }
            Item::NamedImport { from, names, exported, line } => {
                self.em.flush_comments_before(*line);
                if let Some(module) = crate::package::relative_module(path_label, from) {
                    let vis = if *exported { "pub " } else { "" };
                    for (original, alias) in names {
                        let name = safe_ident(original);
                        let renamed = alias.as_deref().map(|a| format!(" as {}", safe_ident(a))).unwrap_or_default();
                        self.em.writeln(&format!("{vis}use {module}.{name}{renamed}"));
                    }
                } else {
                    // The test and assertion APIs are lowered by emit_stmt.
                    let jest = from == "@jest/globals" && names.iter().all(|(name, alias)| {
                        alias.is_none() && matches!(name.as_str(), "describe" | "test" | "it" | "expect")
                    });
                    if !jest && !matches!(from.as_str(), "node:test" | "node:assert" | "node:assert/strict" | "assert") {
                        self.em.diag("M_TS_IMPORT", *line, format!("unresolved named import from {from:?}"));
                    }
                    self.em.writeln(&format!("// ts import {names:?} from {from:?}"));
                }
            }
            Item::Interface {
                is_export,
                name,
                fields,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                self.em.writeln("@copy");
                self.em
                    .writeln(&format!("{vis}struct {} {{", safe_ident(name)));
                self.em.indent += 1;
                for (fname, opt, fty) in fields {
                    let mapped = if *opt {
                        format!("Option<{}>", map_ts_type(fty))
                    } else {
                        map_ts_type(fty)
                    };
                    self.em.writeln(&format!("pub {}: {mapped},", safe_ident(fname)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::TypeAlias {
                is_export,
                name,
                rhs,
                union_variants,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                if self.plan.checked && union_variants.is_empty() && !ts_type_is_dynamic(Some(rhs)) {
                    self.em.writeln(&format!("{vis}type {} = TsValue", safe_ident(name)));
                    return;
                }
                if !union_variants.is_empty() {
                    self.em
                        .writeln(&format!("{vis}enum {} {{", safe_ident(name)));
                    self.em.indent += 1;
                    for (tag, fields) in union_variants {
                        if fields.is_empty() {
                            self.em.writeln(&format!("{},", safe_ident(tag)));
                        } else {
                            let fs: Vec<String> = fields
                                .iter()
                                .map(|(fk, fv)| format!("{}: {}", safe_ident(fk), map_ts_type(fv)))
                                .collect();
                            self.em
                                .writeln(&format!("{} {{ {} }},", safe_ident(tag), fs.join(", ")));
                        }
                    }
                    self.em.indent -= 1;
                    self.em.writeln("}");
                } else {
                    if ts_type_is_dynamic(Some(rhs)) {
                        self.em.diag("M_TS_ANY", *line, format!("type alias `{name}` uses `any`/`unknown`"));
                    }
                    self.em
                        .writeln(&format!("{vis}type {} = {}", safe_ident(name), map_ts_type(rhs)));
                }
                self.em.writeln("");
            }
            Item::Enum {
                is_export,
                name,
                members,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                self.em
                    .writeln(&format!("{vis}enum {} {{", safe_ident(name)));
                self.em.indent += 1;
                for (m, _) in members {
                    self.em.writeln(&format!("{},", safe_ident(m)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::Class {
                is_export,
                name,
                fields,
                methods,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                let sname = safe_ident(name);
                self.em.writeln(&format!("{vis}struct {sname} {{"));
                self.em.indent += 1;
                for (fname, fty) in fields {
                    if ts_type_is_dynamic(Some(fty)) {
                        self.em.diag("M_TS_ANY", *line, format!("field `{fname}` uses `any`/`unknown`"));
                    }
                    self.em
                        .writeln(&format!("pub {}: {},", safe_ident(fname), map_ts_type(fty)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
                if !methods.is_empty() {
                    self.em.writeln(&format!("impl {sname} {{"));
                    self.em.indent += 1;
                    for m in methods {
                        self.emit_fn(m, true);
                    }
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    self.em.writeln("");
                }
            }
            Item::Fn(f) if f.signature => {
                if !self.fn_ret_types.contains_key(&safe_ident(&f.name)) {
                    self.em.diag("M_TS_SIGNATURE", f.line, "function has no implementation");
                }
            }
            Item::Fn(f) if self.plan.checked => self.checked_fn(f),
            Item::Fn(f) => {
                self.em.flush_comments_before(f.line);
                self.emit_fn(f, false);
            }
            Item::Stmt(stmt) | Item::ExportBinding(stmt) => {
                if let Stmt::Var { is_const: true, name, ty, init: Some(value), line } = stmt {
                    if let Some(mapped) = ty.as_deref().map(map_ts_type).or_else(|| self.infer_type(value)) {
                        self.em.flush_comments_before(*line);
                        let vis = if matches!(item, Item::ExportBinding(_)) { "pub " } else { "" };
                        let expr = self.render_expr(value, Some(&mapped));
                        let name = safe_ident(name);
                        self.bind_local(&name, mapped.clone());
                        self.em.writeln(&format!("{vis}const {name}: {mapped} = {expr}"));
                        return;
                    }
                }
                if !self.emit_suite(stmt, "") {
                    self.emit_stmt(stmt);
                }
            }
        }
    }

    fn emit_suite(&mut self, stmt: &Stmt, prefix: &str) -> bool {
        let Stmt::Expr(Expr::Call(callee, args, _), line) = stmt else { return false };
        let Expr::Ident(kind, _) = callee.as_ref() else { return false };
        let [Expr::Str(title, _), Expr::Arrow { params, body, .. }] = args.as_slice() else {
            return false;
        };
        if !params.is_empty() || !matches!(kind.as_str(), "test" | "it" | "describe") {
            return false;
        }
        let name = format!("{prefix}{title}");
        self.em.flush_comments_before(*line);
        if kind == "describe" {
            let nested = format!("{name} / ");
            for child in body {
                if !self.emit_suite(child, &nested) {
                    self.em.diag("M_TS_SUITE", *line, "suite setup needs a shared test fixture");
                    self.emit_stmt(child);
                }
            }
        } else {
            self.em.enter_fn(format!("test:{name}"));
            self.em.writeln(&format!("test {} {{", escape_slime_string(&name)));
            self.em.indent += 1;
            self.local_types.push(BTreeMap::new());
            self.mut_locals = collect_ts_mut_locals(body, &self.fn_mut_params);
            for s in body {
                if self.plan.signatures.is_empty() || !self.checked_assertion(s) {
                    self.emit_stmt(s);
                }
            }
            self.local_types.pop();
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.writeln("");
            self.em.exit_fn(*line, true);
        }
        true
    }

    fn emit_fn(&mut self, f: &FnDecl, in_impl: bool) {
        let fname = safe_ident(&f.name);
        self.em.enter_fn(fname.clone());
        if f.is_async {
            self.em
                .diag("M_TS_ASYNC", f.line, format!("async function `{fname}` requires structured Slime tasks"));
        }
        let mapped_ret = f
            .ret_ty
            .as_deref()
            .map(map_ts_type)
            .unwrap_or_else(|| "()".to_owned());
        let ret_ty = if mapped_ret == "str" && returns_template(&f.body) {
            "String".to_owned()
        } else {
            mapped_ret
        };
        if ts_type_is_dynamic(f.ret_ty.as_deref()) {
            self.em
                .diag("M_TS_ANY", f.line, format!("function `{fname}` returns `any`/`unknown`"));
        }
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, ret_ty.clone());
        let prev_mut = std::mem::replace(&mut self.mut_locals, collect_ts_mut_locals(&f.body, &self.fn_mut_params));
        let mut scope = BTreeMap::new();
        let mut params_out = Vec::new();
        let mut shadow_mut_params: Vec<(String, String)> = Vec::new();
        if in_impl && !f.is_static && f.name != "constructor" {
            params_out.push("mut self".to_owned());
        }
        for p in &f.params {
            if ts_type_is_dynamic(p.ty.as_deref()) {
                self.em
                    .diag("M_TS_ANY", f.line, format!("parameter `{}` uses `any`/`unknown`", p.name));
            }
            let pname = safe_ident(&p.name);
            let mapped = p
                .ty
                .as_deref()
                .map(map_ts_type)
                .unwrap_or_else(|| "f64".to_owned());
            let final_ty = if p.optional && !mapped.starts_with("Option<") {
                format!("Option<{mapped}>")
            } else {
                mapped
            };
            let is_coll = final_ty.starts_with("Vec<") || final_ty.starts_with("Map<");
            let kw = if is_coll && self.mut_locals.contains(&pname) {
                "mut "
            } else {
                ""
            };
            if !is_coll && self.mut_locals.contains(&pname) {
                shadow_mut_params.push((pname.clone(), final_ty.clone()));
            }
            scope.insert(pname.clone(), final_ty.clone());
            params_out.push(format!("{kw}{pname}: {final_ty}"));
        }
        let vis = if f.is_export || in_impl { "pub " } else { "" };
        let ret_clause = if ret_ty == "()" {
            String::new()
        } else {
            format!(" -> {ret_ty}")
        };
        self.em.writeln(&format!(
            "{vis}fn {fname}({}){ret_clause} {{",
            params_out.join(", ")
        ));
        self.em.indent += 1;
        self.local_types.push(scope);
        for (sp, st) in shadow_mut_params {
            self.em.writeln(&format!("let mut {sp}: {st} = {sp}"));
        }
        for st in &f.body {
            self.emit_stmt(st);
        }
        self.local_types.pop();
        self.mut_locals = prev_mut;
        self.cur_ret_ty = prev_ret;
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        self.em.exit_fn(f.line, self.in_test_file && fname.starts_with("test_"));
    }

    fn bind_local(&mut self, name: &str, ty: String) {
        if let Some(scope) = self.local_types.last_mut() {
            scope.insert(name.to_owned(), ty);
        }
    }

    fn lookup_type(&self, name: &str) -> Option<String> {
        for scope in self.local_types.iter().rev() {
            if let Some(ty) = scope.get(name) {
                return Some(ty.clone());
            }
        }
        None
    }

    fn emit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::ObjectBinding(_, _, line) | Stmt::ArrayBinding(_, _, line) => {
                self.em.diag("M_TS_DYNAMIC", *line, "destructuring binding requires known shape");
            }
            Stmt::Decls(decls) => {
                for decl in decls {
                    self.emit_stmt(decl);
                }
            }
            Stmt::Var {
                is_const,
                name,
                ty,
                init,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if ts_type_is_dynamic(ty.as_deref()) {
                    self.em.diag("M_TS_ANY", *line, format!("variable `{name}` uses `any`/`unknown`"));
                }
                let sname = safe_ident(name);
                let ts = ty.as_deref().map(map_ts_type);
                let is_mut = !is_const || self.mut_locals.contains(&sname);
                let kw = if is_mut { "mut " } else { "" };
                let init_s = init
                    .as_ref()
                    .map(|e| self.render_expr(e, ts.as_deref()))
                    .unwrap_or_else(|| "None".to_owned());
                if let Some(t) = ts {
                    self.bind_local(&sname, t.clone());
                    self.em.writeln(&format!("let {kw}{sname}: {t} = {init_s}"));
                } else {
                    if let Some(inf) = init.as_ref().and_then(|e| self.infer_type(e)) {
                        self.bind_local(&sname, inf);
                    }
                    self.em.writeln(&format!("let {kw}{sname} = {init_s}"));
                }
            }
            Stmt::Block(stmts, _) => {
                self.em.writeln("{");
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                for s in stmts {
                    self.emit_stmt(s);
                }
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::If {
                cond,
                then_s,
                else_s,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln(&format!("if {c} {{"));
                self.em.indent += 1;
                self.emit_stmt_body(then_s);
                self.em.indent -= 1;
                if let Some(el) = else_s {
                    self.em.writeln("} else {");
                    self.em.indent += 1;
                    self.emit_stmt_body(el);
                    self.em.indent -= 1;
                }
                self.em.writeln("}");
            }
            Stmt::While { cond, body, line } => {
                self.em.flush_comments_before(*line);
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln(&format!("while {c} {{"));
                self.em.indent += 1;
                self.for_steps.push(None);
                self.emit_stmt_body(body);
                self.for_steps.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::DoWhile { body, cond, line } => {
                self.em.flush_comments_before(*line);
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln("loop {");
                self.em.indent += 1;
                self.for_steps.push(None);
                self.emit_stmt_body(body);
                self.for_steps.pop();
                self.em.writeln(&format!("if !({c}) {{ break }}"));
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                self.em.writeln("{");
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                if let Some(i_stmt) = init {
                    self.emit_stmt(i_stmt);
                }
                let c = cond
                    .as_ref()
                    .map(|e| self.render_expr(e, Some("bool")))
                    .unwrap_or_else(|| "true".to_owned());
                let step_s = step.as_ref().map(|e| self.render_stmt_expr(e));
                self.em.writeln(&format!("while {c} {{"));
                self.em.indent += 1;
                self.for_steps.push(step_s.clone());
                self.emit_stmt_body(body);
                self.for_steps.pop();
                if let Some(ss) = step_s {
                    self.em.writeln(&ss);
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::ForEach {
                is_in,
                var,
                iter,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if *is_in {
                    self.em
                        .diag("M_TS_FOR_IN", *line, "`for..in` dynamic key iteration requires Map/struct refactor");
                }
                let vn = safe_ident(var);
                let is = self.render_expr(iter, None);
                self.em.writeln(&format!("for {vn} in {is} {{"));
                self.em.indent += 1;
                self.for_steps.push(None);
                self.emit_stmt_body(body);
                self.for_steps.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Switch { expr, cases, line } => {
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("match {s} {{"));
                self.em.indent += 1;
                let mut has_default = false;
                for c in cases {
                    let pat = match &c.expr {
                        Some(e) => self.render_expr(e, None),
                        None => {
                            has_default = true;
                            "_".to_owned()
                        }
                    };
                    self.em.writeln(&format!("{pat} => {{"));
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
                if !has_default {
                    self.em.writeln("_ => {},");
                }
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Try {
                try_body,
                catch_var,
                catch_body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_TS_TRY_CATCH", *line, "TypeScript `try`/`catch` requires `Result` propagation");
                self.em.writeln("{ // try");
                self.em.indent += 1;
                for s in try_body {
                    self.emit_stmt(s);
                }
                self.em.indent -= 1;
                let cv = catch_var.as_deref().unwrap_or("_err");
                self.em.writeln(&format!("}} // catch ({cv})"));
                for s in catch_body {
                    self.emit_stmt(s);
                }
            }
            Stmt::Throw(expr, line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_TS_THROW", *line, "TypeScript `throw` requires `Result<T, E>` return");
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("return Err({s})"));
            }
            Stmt::Return(expr, line) => {
                self.em.flush_comments_before(*line);
                match expr {
                    Some(e) => {
                        let exp = self.cur_ret_ty.clone();
                        let s = self.render_expr(e, Some(&exp));
                        self.em.writeln(&format!("return {s}"));
                    }
                    None => self.em.writeln("return"),
                }
            }
            Stmt::Break(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("break");
            }
            Stmt::Continue(line) => {
                self.em.flush_comments_before(*line);
                if let Some(Some(step)) = self.for_steps.last().cloned() {
                    self.em.writeln(&step);
                }
                self.em.writeln("continue");
            }
            Stmt::Expr(expr, line) => {
                self.em.flush_comments_before(*line);
                let s = self.render_stmt_expr(expr);
                self.em.writeln(&s);
            }
        }
    }

    fn emit_stmt_body(&mut self, stmt: &Stmt) {
        if let Stmt::Block(stmts, _) = stmt {
            self.local_types.push(BTreeMap::new());
            for s in stmts {
                self.emit_stmt(s);
            }
            self.local_types.pop();
        } else {
            self.emit_stmt(stmt);
        }
    }

    fn render_stmt_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Postfix("++post", inner, _) | Expr::Unary("++pre", inner, _) => {
                let s = self.render_expr(inner, None);
                let one = if matches!(self.infer_type(inner).as_deref(), Some("i64")) {
                    "1i64"
                } else {
                    "1.0"
                };
                format!("{s} += {one}")
            }
            Expr::Postfix("--post", inner, _) | Expr::Unary("--pre", inner, _) => {
                let s = self.render_expr(inner, None);
                let one = if matches!(self.infer_type(inner).as_deref(), Some("i64")) {
                    "1i64"
                } else {
                    "1.0"
                };
                format!("{s} -= {one}")
            }
            Expr::Call(callee, args, line) => self.render_call(callee, args, *line),
            other => self.render_expr(other, None),
        }
    }

    fn infer_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Num(s, _) => Some(if s.ends_with('n') { "i64".to_owned() } else { "f64".to_owned() }),
            Expr::Str(..) | Expr::Template(..) => Some("str".to_owned()),
            Expr::Bool(..) => Some("bool".to_owned()),
            Expr::Ident(n, _) => self.lookup_type(&safe_ident(n)),
            Expr::As(_, t, _) => Some(map_ts_type(t)),
            Expr::Call(callee, _, _) => {
                if let Expr::Ident(n, _) = callee.as_ref() {
                    return self.fn_ret_types.get(&safe_ident(n)).cloned();
                }
                None
            }
            Expr::Binary(op, l, r, _) => {
                if matches!(*op, "===" | "!==" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else {
                    self.infer_type(l).or_else(|| self.infer_type(r))
                }
            }
            _ => None,
        }
    }

    fn render_expr(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        match expr {
            Expr::Num(raw, _) => {
                let clean = raw.replace('_', "");
                if let Some(big) = clean.strip_suffix('n') {
                    format!("{big}i64")
                } else if matches!(expected_ty, Some("i64" | "i32" | "u32" | "u64" | "usize")) && !clean.contains('.') {
                    format!("{clean}{}", expected_ty.unwrap_or("i64"))
                } else if clean.contains('.') || clean.contains('e') || clean.contains('E') || clean.starts_with("0x") {
                    clean
                } else {
                    format!("{clean}.0")
                }
            }
            Expr::Str(s, _) => {
                let lit = escape_slime_string(s);
                if expected_ty == Some("String") {
                    format!("String.from({lit})")
                } else {
                    lit
                }
            }
            Expr::Template(parts, line) => {
                let mut out = String::from("\"");
                for p in parts {
                    match p {
                        TemplatePart::Text(t) => {
                            let esc = escape_slime_string(t);
                            out.push_str(&esc[1..esc.len() - 1]);
                        }
                        TemplatePart::Expr(e) => {
                            let rendered = match super::parse::template_expression(e) {
                                Ok(expr) => self.render_expr(&expr, None),
                                Err(_) => {
                                    self.em.diag("M_TS_DYNAMIC", *line, format!("verify template interpolation `{e}`"));
                                    e.clone()
                                }
                            };
                            out.push('{');
                            out.push_str(&rendered);
                            out.push('}');
                        }
                    }
                }
                out.push('"');
                if expected_ty == Some("String") {
                    format!("String.from({out})")
                } else {
                    out
                }
            }
            Expr::Regex(r, line) => {
                self.em.diag("M_TS_REGEX", *line, "regex literal requires std.text.regex port");
                escape_slime_string(r)
            }
            Expr::Bool(b, _) => b.to_string(),
            Expr::Null(_) | Expr::Undefined(_) => "None".to_owned(),
            Expr::Ident(n, _) => match n.as_str() {
                "this" => "self".to_owned(),
                other => safe_ident(other),
            },
            Expr::Array(elems, _) => {
                let parts: Vec<String> = elems.iter().map(|e| self.render_expr(e, None)).collect();
                format!("[{}]", parts.join(", "))
            }
            Expr::Object(props, _) => {
                let parts: Vec<String> = props
                    .iter()
                    .map(|(k, v)| format!("{}: {}", safe_ident(k), self.render_expr(v, None)))
                    .collect();
                format!("{{ {} }}", parts.join(", "))
            }
            Expr::Arrow { is_async, params, ret_ty, body, line } => {
                if *is_async {
                    self.em.diag("M_TS_ASYNC", *line, "async arrow/function expression requires structured Slime tasks");
                }
                if ts_type_is_dynamic(ret_ty.as_deref()) {
                    self.em.diag("M_TS_ANY", *line, "arrow/function expression returns `any`/`unknown`");
                }
                let mut scope = BTreeMap::new();
                let mut ps = Vec::with_capacity(params.len());
                for p in params {
                    if ts_type_is_dynamic(p.ty.as_deref()) {
                        self.em.diag("M_TS_ANY", *line, format!("parameter `{}` uses `any`/`unknown`", p.name));
                    }
                    let pname = safe_ident(&p.name);
                    if let Some(ty) = p.ty.as_deref().map(map_ts_type) {
                        scope.insert(pname.clone(), ty.clone());
                        ps.push(format!("{pname}: {ty}"));
                    } else {
                        ps.push(pname);
                    }
                }
                let mut sub_scopes = self.local_types.clone();
                sub_scopes.push(scope);
                let mut sub = TsCtx {
                    plan: self.plan.clone(),
                    scope: checked::Scope::default(),
                    em: PortEmitter::new(Vec::new(), 64),
                    local_types: sub_scopes,
                    fn_ret_types: self.fn_ret_types.clone(),
                    fn_param_types: self.fn_param_types.clone(),
                    fn_mut_params: self.fn_mut_params.clone(),
                    mut_locals: collect_ts_mut_locals(body, &self.fn_mut_params),
                    cur_ret_ty: "()".to_owned(),
                    for_steps: Vec::new(),
                    in_test_file: self.in_test_file,
                    math_tmp_id: self.math_tmp_id,
                };
                for s in body {
                    sub.emit_stmt(s);
                }
                self.math_tmp_id = sub.math_tmp_id;
                self.em.uses_trusted |= sub.em.uses_trusted;
                self.em.capabilities.extend(sub.em.capabilities);
                for d in sub.em.diagnostics {
                    self.em.diag(&d.code, d.line, d.message);
                }
                self.em.obligations.extend(sub.em.obligations);
                let bs = sub
                    .em
                    .out
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("|{}| {{ {bs} }}", ps.join(", "))
            }
            Expr::Unary(op, inner, line) => match *op {
                "await" => {
                    self.em.diag("M_TS_ASYNC", *line, "`await` requires structured Slime task join");
                    self.render_expr(inner, None)
                }
                "typeof" | "delete" => {
                    self.em.diag("M_TS_DYNAMIC", *line, format!("`{op}` requires static Slime type/collection refactor"));
                    format!("\"\" /* {op} {} */", self.render_expr(inner, None))
                }
                "-" if matches!(inner.as_ref(), Expr::Binary(..)) => {
                    format!("-({})", self.render_expr(inner, expected_ty))
                }
                "-" => format!("-{}", self.render_expr(inner, expected_ty)),
                "+" => self.render_expr(inner, expected_ty),
                "!" => {
                    let s = self.render_expr(inner, Some("bool"));
                    if matches!(inner.as_ref(), Expr::Binary(..) | Expr::Ternary(..)) {
                        format!("!({s})")
                    } else {
                        format!("!{s}")
                    }
                }
                "~" => format!("~({})", self.render_expr(inner, expected_ty)),
                _ => self.render_expr(inner, expected_ty),
            },
            Expr::Postfix(op, inner, _) => match *op {
                "!nonnull" => self.render_expr(inner, None),
                _ => self.render_stmt_expr(expr),
            },
            Expr::Binary(op, lhs, rhs, _) => {
                let mapped_op = match *op {
                    "===" => "==",
                    "!==" => "!=",
                    other => other,
                };
                let l = self.render_expr(lhs, expected_ty);
                let r = self.render_expr(rhs, expected_ty);
                if mapped_op == "??" {
                    return format!("match {l} {{ Some(_v) => _v, None => {r} }}");
                }
                let operand = |expr: &Expr, value: String| {
                    if matches!(expr, Expr::Binary(..) | Expr::Ternary(..)) {
                        format!("({value})")
                    } else {
                        value
                    }
                };
                format!("{} {mapped_op} {}", operand(lhs, l), operand(rhs, r))
            }
            Expr::Ternary(cond, t, f, _) => {
                let c = self.render_expr(cond, Some("bool"));
                let ts = self.render_expr(t, expected_ty);
                let fs = self.render_expr(f, expected_ty);
                format!("if {c} {{ {ts} }} else {{ {fs} }}")
            }
            Expr::As(inner, ty, line) => {
                if ts_type_is_dynamic(Some(ty)) {
                    self.em.diag("M_TS_ANY", *line, "`as any`/`as unknown` cast bypasses types");
                }
                self.render_expr(inner, Some(&map_ts_type(ty)))
            }
            Expr::Call(callee, args, line) => self.render_call(callee, args, *line),
            Expr::New(callee, args, _) => {
                let cname = self.render_expr(callee, None);
                if matches!(cname.as_str(), "Map" | "Set") {
                    return format!("{cname}.new()");
                }
                let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                format!("{cname}.new({})", rendered.join(", "))
            }
            Expr::Index(base, idx, _) => {
                let b = self.render_expr(base, None);
                let i = self.render_expr(idx, Some("usize"));
                format!("{b}[{i}]")
            }
            Expr::Member {
                base,
                field,
                optional,
                line,
            } => {
                if *optional {
                    self.em.diag("M_TS_OPTIONAL_CHAIN", *line, "verify optional chaining `?.` Option match");
                }
                let b = self.render_expr(base, None);
                if field == "length" {
                    return if matches!(expected_ty, Some("f64")) {
                        format!("{b}.len().to_f64()")
                    } else {
                        format!("{b}.len()")
                    };
                }
                format!("{b}.{}", safe_ident(field))
            }
        }
    }

    fn render_call(&mut self, callee: &Expr, args: &[Expr], _line: usize) -> String {
        if let Expr::Member { base, field, .. } = callee {
            if matches!(base.as_ref(), Expr::Ident(n, _) if n == "console") && field == "log" {
                let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                return format!("println({})", rendered.join(", "));
            }
            if matches!(base.as_ref(), Expr::Ident(n, _) if n == "assert")
                && matches!(field.as_str(), "equal" | "strictEqual" | "deepStrictEqual")
                && args.len() >= 2
            {
                let a = self.render_expr(&args[0], None);
                let b = self.render_expr(&args[1], None);
                return format!("assert {a} == {b}");
            }
            if field == "toBe" && args.len() == 1 {
                if let Expr::Call(ec, eargs, _) = base.as_ref() {
                    if matches!(ec.as_ref(), Expr::Ident(n, _) if n == "expect") && eargs.len() == 1 {
                        let a = self.render_expr(&eargs[0], None);
                        let b = self.render_expr(&args[0], None);
                        return format!("assert {a} == {b}");
                    }
                }
            }
            if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Math") {
                if args.len() == 1 {
                    let a = self.render_expr(&args[0], Some("f64"));
                    match field.as_str() {
                        "floor" | "ceil" | "round" | "sqrt" | "abs" | "sin" | "cos" => {
                            return format!("{a}.{field}()");
                        }
                        "trunc" => return format!("{a}.trunc_i32()"),
                        _ => {}
                    }
                } else if args.len() == 2 {
                    let a = self.render_expr(&args[0], Some("f64"));
                    let b = self.render_expr(&args[1], Some("f64"));
                    let cmp = match field.as_str() {
                        "max" => Some(">"),
                        "min" => Some("<"),
                        _ => None,
                    };
                    if let Some(op) = cmp {
                        let ta = format!("_m{}", self.math_tmp_id);
                        let tb = format!("_m{}", self.math_tmp_id + 1);
                        self.math_tmp_id += 2;
                        return format!(
                            "{{ let {ta} = {a}; let {tb} = {b}; if !({ta} == {ta}) {{ {ta} }} else if !({tb} == {tb}) {{ {tb} }} else if {ta} {op} {tb} {{ {ta} }} else {{ {tb} }} }}"
                        );
                    }
                }
            }
        }
        let c = self.render_expr(callee, None);
        let (ptypes, pmuts) = match callee {
            Expr::Ident(n, _) => (
                self.fn_param_types.get(&safe_ident(n)).cloned().unwrap_or_default(),
                self.fn_mut_params.get(&safe_ident(n)).cloned().unwrap_or_default(),
            ),
            _ => (Vec::new(), Vec::new()),
        };
        let rendered: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let val = self.render_expr(a, ptypes.get(i).map(String::as_str));
                if pmuts.get(i).copied().unwrap_or(false) && !val.starts_with("mut ") {
                    format!("mut {val}")
                } else {
                    val
                }
            })
            .collect();
        format!("{c}({})", rendered.join(", "))
    }
}

fn returns_template(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(Some(Expr::Template(..)), _) => true,
        Stmt::Block(ss, _) | Stmt::Decls(ss) => returns_template(ss),
        Stmt::If { then_s, else_s, .. } => {
            returns_template(std::slice::from_ref(then_s.as_ref()))
                || else_s
                    .as_deref()
                    .is_some_and(|e| returns_template(std::slice::from_ref(e)))
        }
        Stmt::While { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::For { body, .. }
        | Stmt::ForEach { body, .. } => returns_template(std::slice::from_ref(body.as_ref())),
        Stmt::Switch { cases, .. } => cases.iter().any(|c| returns_template(&c.body)),
        Stmt::Try { try_body, catch_body, .. } => {
            returns_template(try_body) || returns_template(catch_body)
        }
        _ => false,
    })
}

fn collect_ts_mut_locals(
    stmts: &[Stmt],
    fn_mut_params: &BTreeMap<String, Vec<bool>>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for s in stmts {
        match s {
            Stmt::Block(ss, _) | Stmt::Decls(ss) => {
                out.extend(collect_ts_mut_locals(ss, fn_mut_params));
            }
            Stmt::Var { init: Some(e), .. } | Stmt::Return(Some(e), _) | Stmt::Expr(e, _) => {
                collect_ts_mut_expr(e, fn_mut_params, &mut out);
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                collect_ts_mut_expr(cond, fn_mut_params, &mut out);
                out.extend(collect_ts_mut_locals(std::slice::from_ref(then_s.as_ref()), fn_mut_params));
                if let Some(el) = else_s {
                    out.extend(collect_ts_mut_locals(std::slice::from_ref(el.as_ref()), fn_mut_params));
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
                collect_ts_mut_expr(cond, fn_mut_params, &mut out);
                out.extend(collect_ts_mut_locals(std::slice::from_ref(body.as_ref()), fn_mut_params));
            }
            Stmt::For { init, cond, step, body, .. } => {
                if let Some(i) = init {
                    out.extend(collect_ts_mut_locals(std::slice::from_ref(i.as_ref()), fn_mut_params));
                }
                if let Some(c) = cond {
                    collect_ts_mut_expr(c, fn_mut_params, &mut out);
                }
                if let Some(st) = step {
                    collect_ts_mut_expr(st, fn_mut_params, &mut out);
                }
                out.extend(collect_ts_mut_locals(std::slice::from_ref(body.as_ref()), fn_mut_params));
            }
            Stmt::ForEach { body, .. } => {
                out.extend(collect_ts_mut_locals(std::slice::from_ref(body.as_ref()), fn_mut_params));
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    out.extend(collect_ts_mut_locals(&c.body, fn_mut_params));
                }
            }
            _ => {}
        }
    }
    out
}

fn collect_ts_mut_expr(
    expr: &Expr,
    fn_mut_params: &BTreeMap<String, Vec<bool>>,
    out: &mut BTreeSet<String>,
) {
    match expr {
        Expr::Binary(op, l, r, _) => {
            if matches!(*op, "=" | "+=" | "-=" | "*=" | "/=") {
                if let Expr::Ident(n, _) = l.as_ref() {
                    out.insert(safe_ident(n));
                }
            }
            collect_ts_mut_expr(l, fn_mut_params, out);
            collect_ts_mut_expr(r, fn_mut_params, out);
        }
        Expr::Postfix("++post" | "--post", inner, _) | Expr::Unary("++pre" | "--pre", inner, _) => {
            if let Expr::Ident(n, _) = inner.as_ref() {
                out.insert(safe_ident(n));
            }
            collect_ts_mut_expr(inner, fn_mut_params, out);
        }
        Expr::Unary(_, inner, _) | Expr::Postfix(_, inner, _) | Expr::As(inner, _, _) => {
            collect_ts_mut_expr(inner, fn_mut_params, out);
        }
        Expr::Ternary(c, t, f, _) => {
            collect_ts_mut_expr(c, fn_mut_params, out);
            collect_ts_mut_expr(t, fn_mut_params, out);
            collect_ts_mut_expr(f, fn_mut_params, out);
        }
        Expr::Call(callee, args, _) => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if let Some(pmuts) = fn_mut_params.get(&safe_ident(name)) {
                    for (i, a) in args.iter().enumerate() {
                        if pmuts.get(i).copied().unwrap_or(false) {
                            if let Expr::Ident(n, _) = a {
                                out.insert(safe_ident(n));
                            }
                        }
                    }
                }
            }
            if let Expr::Member { base, field, .. } = callee.as_ref() {
                if matches!(
                    field.as_str(),
                    "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "set" | "delete" | "clear"
                ) {
                    if let Expr::Ident(n, _) = base.as_ref() {
                        out.insert(safe_ident(n));
                    }
                }
            }
            collect_ts_mut_expr(callee, fn_mut_params, out);
            for a in args {
                collect_ts_mut_expr(a, fn_mut_params, out);
            }
        }
        Expr::Array(elems, _) => {
            for e in elems {
                collect_ts_mut_expr(e, fn_mut_params, out);
            }
        }
        Expr::Object(props, _) => {
            for (_, v) in props {
                collect_ts_mut_expr(v, fn_mut_params, out);
            }
        }
        Expr::Member { base, .. } => collect_ts_mut_expr(base, fn_mut_params, out),
        Expr::Index(base, idx, _) => {
            collect_ts_mut_expr(base, fn_mut_params, out);
            collect_ts_mut_expr(idx, fn_mut_params, out);
        }
        _ => {}
    }
}
