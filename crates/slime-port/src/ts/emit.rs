//! TypeScript-to-Slime emitter mapping interfaces/classes -> structs+impls,
//! discriminated unions -> enums, `test`/`it`/`assert` -> Slime tests, and flagging
//! `any`, `unknown`, `async`/`await`, regex, `try`/`catch`, and dynamic throws honestly.

use crate::common::{escape_slime_string, safe_ident, PortEmitter, SourceComment};
use crate::ts::ast::{Expr, FnDecl, Item, Stmt, TsFile};
use crate::ts::lex::TemplatePart;
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

mod checked;
mod lower;

/// `(tag_field, [(variant_name, [(field_name, ts_ty)])])`.
type UnionDef = (String, Vec<UnionVariant>);
type UnionVariant = (String, Vec<(String, String)>);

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
    /// Default expressions per function parameter.
    fn_defaults: BTreeMap<String, Vec<Option<Expr>>>,
    /// Index of trailing `...rest` parameter when present.
    fn_rest_idx: BTreeMap<String, Option<usize>>,
    /// Parsed class definitions for `extends` flattening and constructor synthesis.
    class_defs: BTreeMap<String, lower::ClassInfo>,
    /// Known struct/interface/class field shapes `(field_name, slime_ty)`.
    struct_shapes: BTreeMap<String, Vec<(String, String)>>,
    /// Declared generic type parameters for interfaces/classes (for instantiating object literals).
    struct_type_params: BTreeMap<String, Vec<String>>,
    /// Known getter names per class/struct.
    class_getters: BTreeMap<String, BTreeSet<String>>,
    /// Known class method return types `(class, method) -> slime_ty`.
    method_ret_types: BTreeMap<(String, String), String>,
    /// Known discriminated unions `name -> (tag_field, [(variant, [(field, ts_ty)])])`.
    union_defs: BTreeMap<String, UnionDef>,
    /// Active narrowed discriminated-union bindings (`var_name -> bound_fields`).
    narrowed_union: BTreeMap<String, BTreeSet<String>>,
    /// Mutated local bindings (for `let mut`).
    mut_locals: BTreeSet<String>,
    /// Active function return type.
    cur_ret_ty: String,
    /// Stack of `for`-loop step expressions emitted before `continue`.
    for_steps: Vec<Option<String>>,
    /// True inside a test file.
    in_test_file: bool,
    /// True while emitting a synthesized class constructor (`this` -> `_ts_self`).
    in_ctor: bool,
    /// Monotonic counter for single-evaluation `Math.max`/`Math.min` and lowering temporaries.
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
        fn_defaults: BTreeMap::new(),
        fn_rest_idx: BTreeMap::new(),
        class_defs: BTreeMap::new(),
        struct_shapes: BTreeMap::new(),
        struct_type_params: BTreeMap::new(),
        class_getters: BTreeMap::new(),
        method_ret_types: BTreeMap::new(),
        union_defs: BTreeMap::new(),
        narrowed_union: BTreeMap::new(),
        mut_locals: BTreeSet::new(),
        cur_ret_ty: "()".to_owned(),
        for_steps: Vec::new(),
        in_test_file: is_test_file,
        in_ctor: false,
        math_tmp_id: 0,
    };

    for item in &file.items {
        match item {
            Item::Interface { name, type_params, fields, .. } => {
                let sname = safe_ident(name);
                if !type_params.is_empty() {
                    ctx.struct_type_params.insert(
                        sname.clone(),
                        type_params.iter().map(|t| safe_ident(t)).collect(),
                    );
                }
                ctx.struct_shapes.insert(
                    sname,
                    fields
                        .iter()
                        .map(|(fk, opt, fv)| {
                            let m = map_ts_field_type(fv);
                            (safe_ident(fk), if *opt { format!("Option<{m}>") } else { m })
                        })
                        .collect(),
                );
            }
            Item::TypeAlias { name, union_variants, union_tag, .. } if !union_variants.is_empty() => {
                ctx.union_defs.insert(
                    safe_ident(name),
                    (
                        union_tag.clone().unwrap_or_else(|| "kind".to_owned()),
                        union_variants.clone(),
                    ),
                );
            }
            Item::Class { name, extends, fields, methods, .. } => {
                ctx.class_defs.insert(
                    name.clone(),
                    lower::ClassInfo {
                        extends: extends.clone(),
                        fields: fields.clone(),
                        methods: methods.clone(),
                    },
                );
            }
            _ => {}
        }
    }
    let class_names: Vec<String> = ctx.class_defs.keys().cloned().collect();
    for cname in class_names {
        let (fields, methods) = ctx.flatten_class(&cname);
        let sname = safe_ident(&cname);
        ctx.struct_shapes.insert(
            sname.clone(),
            fields.iter().map(|(k, v)| (safe_ident(k), map_ts_field_type(v))).collect(),
        );
        let mut getters = BTreeSet::new();
        for m in methods {
            let mname = safe_ident(&m.name);
            let mret = m.ret_ty.as_deref().map(map_ts_type).unwrap_or_else(|| "()".to_owned());
            ctx.method_ret_types.insert((sname.clone(), mname.clone()), mret);
            if collect_ts_mut_locals(&m.body, &BTreeMap::new()).contains("self") {
                ctx.fn_mut_params.insert(format!(".{mname}"), vec![true]);
            }
            if m.is_getter {
                getters.insert(mname);
            }
        }
        if !getters.is_empty() {
            ctx.class_getters.insert(sname, getters);
        }
    }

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
            ctx.fn_defaults
                .insert(fname.clone(), f.params.iter().map(|p| p.default.clone()).collect());
            ctx.fn_rest_idx
                .insert(fname.clone(), f.params.iter().position(|p| p.is_rest));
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

fn map_ts_field_type(raw: &str) -> String {
    let mapped = map_ts_type(raw);
    match mapped.as_str() {
        "str" => "String".to_owned(),
        "Option<str>" => "Option<String>".to_owned(),
        _ => mapped,
    }
}

fn map_ts_type(raw: &str) -> String {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix('(') {
        if let Some((params_s, ret_s)) = rest.split_once(")=>") {
            let ps: Vec<String> = params_s
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| p.split_once(':').map(|(_, ty)| map_ts_type(ty)).unwrap_or_else(|| "Any".to_owned()))
                .collect();
            let rt = map_ts_type(ret_s);
            return if rt == "()" {
                format!("fn({})", ps.join(", "))
            } else {
                format!("fn({}) -> {rt}", ps.join(", "))
            };
        }
    }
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
                    let args: Vec<String> = inner.split(',').map(map_ts_field_type).collect();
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
                type_params,
                fields,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                let tparams = lower::format_ts_type_params(type_params);
                let mapped_fields: Vec<(String, String)> = fields
                    .iter()
                    .map(|(fname, opt, fty)| {
                        let base = map_ts_field_type(fty);
                        let mapped = if *opt { format!("Option<{base}>") } else { base };
                        (safe_ident(fname), mapped)
                    })
                    .collect();
                let all_copy = type_params.is_empty()
                    && mapped_fields.iter().all(|(_, t)| {
                    !t.contains("String")
                        && !t.contains("Vec<")
                        && !t.contains("Map<")
                        && !t.contains("Set<")
                        && !t.contains("str")
                });
                if all_copy {
                    self.em.writeln("@copy");
                }
                self.em
                    .writeln(&format!("{vis}struct {}{tparams} {{", safe_ident(name)));
                self.em.indent += 1;
                for (fname, mapped) in mapped_fields {
                    self.em.writeln(&format!("pub {fname}: {mapped},"));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::TypeAlias {
                is_export,
                name,
                type_params,
                rhs,
                union_variants,
                line,
                ..
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                let tparams = lower::format_ts_type_params(type_params);
                if self.plan.checked && union_variants.is_empty() && !ts_type_is_dynamic(Some(rhs)) {
                    self.em.writeln(&format!("{vis}type {}{tparams} = TsValue", safe_ident(name)));
                    return;
                }
                if !union_variants.is_empty() {
                    self.em
                        .writeln(&format!("{vis}enum {}{tparams} {{", safe_ident(name)));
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
                        .writeln(&format!("{vis}type {}{tparams} = {}", safe_ident(name), map_ts_type(rhs)));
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
                type_params,
                extends,
                methods,
                line,
                ..
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_export { "pub " } else { "" };
                let sname = safe_ident(name);
                let tparams = lower::format_ts_type_params(type_params);
                let (flat_fields, flat_methods) = self.flatten_class(name);
                self.em.writeln(&format!("{vis}struct {sname}{tparams} {{"));
                self.em.indent += 1;
                for (fname, fty) in &flat_fields {
                    if ts_type_is_dynamic(Some(fty)) {
                        self.em.diag("M_TS_ANY", *line, format!("field `{fname}` uses `any`/`unknown`"));
                    }
                    self.em
                        .writeln(&format!("pub {}: {},", safe_ident(fname), map_ts_field_type(fty)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
                let ctor = methods.iter().find(|m| m.name == "constructor");
                if ctor.is_some() || !flat_methods.is_empty() {
                    self.em.writeln(&format!("impl{tparams} {sname}{tparams} {{"));
                    self.em.indent += 1;
                    if let Some(c) = ctor {
                        self.emit_constructor(name, extends.as_deref(), &flat_fields, c);
                    }
                    for m in &flat_methods {
                        self.emit_fn(m, Some(&sname));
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
                self.emit_fn(f, None);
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

    fn emit_fn(&mut self, f: &FnDecl, self_ty: Option<&str>) {
        let in_impl = self_ty.is_some();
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
        if let Some(st) = self_ty {
            scope.insert("self".to_owned(), st.to_owned());
        }
        let mut params_out = Vec::new();
        let mut shadow_mut_params: Vec<(String, String)> = Vec::new();
        if in_impl && !f.is_static && f.name != "constructor" {
            let mutates_self = self.mut_locals.contains("self");
            params_out.push(if mutates_self { "mut self" } else { "self" }.to_owned());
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
            let is_returned_generic = !f.type_params.is_empty()
                && p.ty.as_deref().is_some_and(|t| f.type_params.iter().any(|tp| tp == t))
                && f.ret_ty.as_deref() == p.ty.as_deref();
            let kw = if is_returned_generic {
                "take "
            } else if is_coll && self.mut_locals.contains(&pname) {
                "mut "
            } else {
                ""
            };
            if !is_coll && !is_returned_generic && self.mut_locals.contains(&pname) {
                shadow_mut_params.push((pname.clone(), final_ty.clone()));
            }
            scope.insert(pname.clone(), final_ty.clone());
            params_out.push(format!("{kw}{pname}: {final_ty}"));
        }
        let vis = if f.is_export || in_impl { "pub " } else { "" };
        let tparams = lower::format_ts_type_params(&f.type_params);
        let ret_clause = if ret_ty == "()" {
            String::new()
        } else {
            format!(" -> {ret_ty}")
        };
        self.em.writeln(&format!(
            "{vis}fn {fname}{tparams}({}){ret_clause} {{",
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
            Stmt::ObjectBinding(fields, source, line) => {
                let src_ty = self.infer_type(source);
                if let Some(shape) = src_ty.as_deref().and_then(|t| self.struct_shapes.get(t)).cloned() {
                    let all_known = fields.iter().all(|(name, _)| {
                        shape.iter().any(|(fk, _)| *fk == safe_ident(name))
                    });
                    if all_known {
                        let s = self.render_expr(source, None);
                        for (name, default) in fields {
                            let sname = safe_ident(name);
                            let fty = shape
                                .iter()
                                .find(|(fk, _)| *fk == sname)
                                .map(|(_, t)| t.clone())
                                .unwrap_or_else(|| "f64".to_owned());
                            let val = if let Some(def) = default {
                                let d = self.render_expr(def, None);
                                format!("match {s}.{sname} {{ Some(_ts_dv) => _ts_dv, None => {d} }}")
                            } else {
                                format!("{s}.{sname}")
                            };
                            self.bind_local(&sname, fty);
                            self.em.writeln(&format!("let {sname} = {val}"));
                        }
                        return;
                    }
                }
                self.em.diag("M_TS_DYNAMIC", *line, "destructuring binding requires known shape");
            }
            Stmt::ArrayBinding(names, source, line) => {
                if let Expr::Array(elems, _) = source {
                    if elems.len() >= names.len() {
                        for (i, nm) in names.iter().enumerate() {
                            if let Some(raw) = nm {
                                let sname = safe_ident(raw);
                                let v = self.render_expr(&elems[i], None);
                                if let Some(inf) = self.infer_type(&elems[i]) {
                                    self.bind_local(&sname, inf);
                                }
                                self.em.writeln(&format!("let {sname} = {v}"));
                            }
                        }
                        return;
                    }
                }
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
                if self.try_emit_union_if(cond, then_s, else_s.as_deref(), *line) {
                    return;
                }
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
                if self.try_emit_union_switch(expr, cases, *line) {
                    return;
                }
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("match {s} {{"));
                self.em.indent += 1;
                let mut has_default = false;
                let mut pending_pats: Vec<String> = Vec::new();
                for (ci, c) in cases.iter().enumerate() {
                    if c.body.is_empty() {
                        if let Some(ce) = &c.expr {
                            pending_pats.push(self.render_expr(ce, None));
                            continue;
                        }
                    }
                    let pat = match &c.expr {
                        Some(e) => {
                            pending_pats.push(self.render_expr(e, None));
                            std::mem::take(&mut pending_pats).join(" | ")
                        }
                        None => {
                            has_default = true;
                            pending_pats.clear();
                            "_".to_owned()
                        }
                    };
                    self.em.writeln(&format!("{pat} => {{"));
                    self.em.indent += 1;
                    let mut idx = ci;
                    loop {
                        let mut terminated = false;
                        let mut cond_break = false;
                        for cs in &cases[idx].body {
                            if matches!(cs, Stmt::Break(_)) {
                                terminated = true;
                                break;
                            }
                            if matches!(cs, Stmt::Return(..) | Stmt::Continue(_) | Stmt::Throw(..)) {
                                self.emit_stmt(cs);
                                terminated = true;
                                break;
                            }
                            if stmt_contains_break(cs) {
                                cond_break = true;
                            }
                            self.emit_stmt(cs);
                        }
                        if terminated || idx + 1 >= cases.len() {
                            break;
                        }
                        if cond_break {
                            self.em.diag(
                                "M_TS_FALLTHROUGH",
                                *line,
                                "TypeScript switch fallthrough with conditional break requires manual review",
                            );
                            break;
                        }
                        idx += 1;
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
                finally_body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_TS_TRY_CATCH", *line, "TypeScript `try`/`catch` requires `Result` propagation");
                if !finally_body.is_empty() {
                    self.em.writeln("defer {");
                    self.em.indent += 1;
                    for s in finally_body {
                        self.emit_stmt(s);
                    }
                    self.em.indent -= 1;
                    self.em.writeln("}");
                }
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
            Expr::Ident(n, _) => {
                if n == "this" {
                    return self.lookup_type("self").or_else(|| Some(self.cur_ret_ty.clone()));
                }
                self.lookup_type(&safe_ident(n))
            }
            Expr::Array(elems, _) => {
                let et = elems.first().and_then(|e| self.infer_type(e)).unwrap_or_else(|| "f64".to_owned());
                Some(format!("Vec<{et}>"))
            }
            Expr::Index(base, _, _) => {
                let bty = self.infer_type(base)?;
                if matches!(bty.as_str(), "str" | "String") {
                    Some("u8".to_owned())
                } else {
                    bty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')).map(str::to_owned)
                }
            }
            Expr::New(callee, type_args, _, _) => {
                let Expr::Ident(name, _) = callee.as_ref() else {
                    return None;
                };
                if !type_args.is_empty() {
                    let mapped: Vec<String> = type_args.iter().map(|t| map_ts_type(t)).collect();
                    return Some(format!("{}<{}>", safe_ident(name), mapped.join(", ")));
                }
                Some(safe_ident(name))
            }
            Expr::As(_, t, _) => Some(map_ts_type(t)),
            Expr::Member { base, field, optional, .. } => {
                if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Math")
                    && matches!(field.as_str(), "PI" | "E")
                {
                    return Some("f64".to_owned());
                }
                if field == "length" || field == "size" {
                    return Some("f64".to_owned());
                }
                let bty = self.infer_type(base)?;
                let target_ty = if *optional {
                    bty.strip_prefix("Option<")?.strip_suffix('>')?.to_owned()
                } else {
                    bty
                };
                let fname = safe_ident(field);
                let out = self
                    .struct_shapes
                    .get(&target_ty)
                    .and_then(|fs| fs.iter().find(|(k, _)| *k == fname).map(|(_, t)| t.clone()))
                    .or_else(|| self.method_ret_types.get(&(target_ty.clone(), fname)).cloned())?;
                if *optional {
                    Some(format!("Option<{out}>"))
                } else {
                    Some(out)
                }
            }
            Expr::Call(callee, args, _) => {
                if let Expr::Ident(n, _) = callee.as_ref() {
                    return self.fn_ret_types.get(&safe_ident(n)).cloned();
                }
                if let Expr::Member { base, field, .. } = callee.as_ref() {
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Math") {
                        return Some("f64".to_owned());
                    }
                    let bty = self.infer_type(base)?;
                    match field.as_str() {
                        "trim" | "trimStart" | "trimEnd" | "slice" => return Some(bty),
                        "toLowerCase" | "toUpperCase" | "repeat" | "join" => return Some("String".to_owned()),
                        "startsWith" | "endsWith" | "includes" | "has" | "some" | "every" => {
                            return Some("bool".to_owned());
                        }
                        "indexOf" => return Some("f64".to_owned()),
                        "split" => return Some("Vec<str>".to_owned()),
                        "get" => {
                            if let Some(inner) = bty.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                                if let Some((_, v)) = inner.split_once(',') {
                                    return Some(format!("Option<{}>", v.trim()));
                                }
                            }
                        }
                        "filter" => return Some(bty),
                        "map" => {
                            if let Some(Expr::Arrow { ret_ty: Some(rt), .. }) = args.first() {
                                return Some(format!("Vec<{}>", map_ts_type(rt)));
                            }
                            return Some(bty);
                        }
                        "find" => {
                            if let Some(inner) = bty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                                return Some(format!("Option<{inner}>"));
                            }
                        }
                        "reduce" => {
                            return args.get(1).and_then(|e| self.infer_type(e));
                        }
                        _ => {
                            if let Some(rt) = self.method_ret_types.get(&(bty, safe_ident(field))) {
                                return Some(rt.clone());
                            }
                        }
                    }
                }
                None
            }
            Expr::Unary(op, inner, _) => match *op {
                "!" => Some("bool".to_owned()),
                "-" | "+" | "~" => self.infer_type(inner),
                _ => None,
            },
            Expr::Binary(op, l, r, _) => {
                if *op == "??" {
                    let lt = self.infer_type(l);
                    return lt
                        .as_deref()
                        .and_then(|t| t.strip_prefix("Option<")?.strip_suffix('>').map(str::to_owned))
                        .or_else(|| self.infer_type(r));
                }
                if matches!(*op, "===" | "!==" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else if *op == "+"
                    && (matches!(self.infer_type(l).as_deref(), Some("str" | "String"))
                        || matches!(self.infer_type(r).as_deref(), Some("str" | "String")))
                {
                    Some("String".to_owned())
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
                "this" => if self.in_ctor { "_ts_self" } else { "self" }.to_owned(),
                other => {
                    let s = safe_ident(other);
                    if expected_ty == Some("String") && self.lookup_type(&s).as_deref() == Some("str") {
                        format!("String.from({s})")
                    } else {
                        s
                    }
                }
            },
            Expr::Array(elems, _) => {
                let elem_ty = expected_ty
                    .and_then(|et| et.strip_prefix("Vec<")?.strip_suffix('>'))
                    .map(str::to_owned)
                    .or_else(|| elems.first().and_then(|e| self.infer_type(e)));
                if let Some(elem_ty) = elem_ty {
                    if !elems.is_empty() || expected_ty.is_some_and(|et| et.starts_with("Vec<")) {
                        let tmp = self.next_tmp("arr");
                        let mut out = format!("{{ let mut {tmp}: Vec<{elem_ty}> = Vec.new(); ");
                        for e in elems {
                            out.push_str(&format!("{tmp}.push({}); ", self.render_expr(e, Some(&elem_ty))));
                        }
                        out.push_str(&format!("{tmp} }}"));
                        return out;
                    }
                }
                let parts: Vec<String> = elems.iter().map(|e| self.render_expr(e, None)).collect();
                format!("[{}]", parts.join(", "))
            }
            Expr::Object(props, _) => {
                if let Some(et) = expected_ty {
                    let base_et = et.split('<').next().unwrap_or(et);
                    if let Some((tag_field, variants)) = self.union_defs.get(base_et).cloned() {
                        if let Some((_, Expr::Str(tag, _))) = props.iter().find(|(k, _)| k == &tag_field) {
                            if let Some((_, vfields)) = variants.iter().find(|(t, _)| t == tag) {
                                let parts: Vec<String> = props
                                    .iter()
                                    .filter(|(k, _)| k != &tag_field)
                                    .map(|(k, v)| {
                                        let ft = vfields
                                            .iter()
                                            .find(|(fk, _)| fk == k)
                                            .map(|(_, t)| map_ts_type(t));
                                        format!("{}: {}", safe_ident(k), self.render_expr(v, ft.as_deref()))
                                    })
                                    .collect();
                                return format!("{base_et}.{} {{ {} }}", safe_ident(tag), parts.join(", "));
                            }
                        }
                    }
                    if let Some(shape) = self.struct_shapes.get(base_et).cloned() {
                        let mut subst: BTreeMap<String, String> = BTreeMap::new();
                        if let Some(args_s) = et.split_once('<').and_then(|(_, r)| r.strip_suffix('>')) {
                            if let Some(params) = self.struct_type_params.get(base_et) {
                                for (tp, ta) in params.iter().zip(args_s.split(',').map(str::trim)) {
                                    subst.insert(tp.clone(), ta.to_owned());
                                }
                            }
                        }
                        let parts: Vec<String> = props
                            .iter()
                            .map(|(k, v)| {
                                let sk = safe_ident(k);
                                let ft = shape
                                    .iter()
                                    .find(|(fk, _)| *fk == sk)
                                    .map(|(_, t)| subst.get(t).map(String::as_str).unwrap_or(t.as_str()));
                                format!("{sk}: {}", self.render_expr(v, ft))
                            })
                            .collect();
                        return format!("{base_et} {{ {} }}", parts.join(", "));
                    }
                }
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
                    fn_defaults: self.fn_defaults.clone(),
                    fn_rest_idx: self.fn_rest_idx.clone(),
                    class_defs: self.class_defs.clone(),
                    struct_shapes: self.struct_shapes.clone(),
                    struct_type_params: self.struct_type_params.clone(),
                    class_getters: self.class_getters.clone(),
                    method_ret_types: self.method_ret_types.clone(),
                    union_defs: self.union_defs.clone(),
                    narrowed_union: self.narrowed_union.clone(),
                    mut_locals: collect_ts_mut_locals(body, &self.fn_mut_params),
                    cur_ret_ty: "()".to_owned(),
                    for_steps: Vec::new(),
                    in_test_file: self.in_test_file,
                    in_ctor: false,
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
                if *op == "??" {
                    let l = self.render_expr(lhs, None);
                    let r = self.render_expr(rhs, expected_ty);
                    return format!("match {l} {{ Some(_v) => _v, None => {r} }}");
                }
                if *op == "+" {
                    let lt = self.infer_type(lhs);
                    let rt = self.infer_type(rhs);
                    if matches!(lt.as_deref(), Some("str" | "String"))
                        || matches!(rt.as_deref(), Some("str" | "String"))
                    {
                        let l = self.render_expr(lhs, None);
                        let r = self.render_expr(rhs, None);
                        let la = self.next_tmp("sa");
                        let rb = self.next_tmp("sb");
                        return format!("{{ let {la} = {l}; let {rb} = {r}; \"{{{la}}}{{{rb}}}\" }}");
                    }
                }
                if *op == "**" {
                    let l = self.render_expr(lhs, Some("f64"));
                    let r = self.render_expr(rhs, Some("f64"));
                    return format!("({l}).pow({r})");
                }
                if *op == ">>>" {
                    let l = self.render_expr(lhs, Some("f64"));
                    let r = self.render_expr(rhs, Some("f64"));
                    let u = self.next_tmp("u");
                    let t = self.next_tmp("t");
                    let m = self.next_tmp("m");
                    let su = self.next_tmp("su");
                    let st = self.next_tmp("st");
                    let sm = self.next_tmp("sm");
                    return format!(
                        "({{ let {u}: f64 = ({l}); let {su}: f64 = ({r}); \
                         let _lhs: u32 = if (({u} - {u}) != 0.0) || ({u} == 0.0) {{ 0u32 }} else {{ let {t}: f64 = if {u} < 0.0 {{ {u}.ceil() }} else {{ {u}.floor() }}; let {m}: f64 = {t} - ({t} / 4294967296.0).floor() * 4294967296.0; {m}.to_u64().wrapping_to_u32() }}; \
                         let _rhs: u32 = if (({su} - {su}) != 0.0) || ({su} == 0.0) {{ 0u32 }} else {{ let {st}: f64 = if {su} < 0.0 {{ {su}.ceil() }} else {{ {su}.floor() }}; let {sm}: f64 = {st} - ({st} / 4294967296.0).floor() * 4294967296.0; {sm}.to_u64().wrapping_to_u32() }}; \
                         (_lhs >> (_rhs & 31u32)).to_f64() }})"
                    );
                }
                let mapped_op = match *op {
                    "===" => "==",
                    "!==" => "!=",
                    other => other,
                };
                if matches!(*op, "==" | "!=" | "===" | "!==") {
                    let lt = self.infer_type(lhs);
                    let rt = self.infer_type(rhs);
                    if lt.as_deref() == Some("u8") {
                        if let Expr::Str(ch, _) = rhs.as_ref() {
                            if ch.len() == 1 {
                                let l = self.render_expr(lhs, None);
                                return format!("{l} {mapped_op} {}u8", ch.as_bytes()[0]);
                            }
                        }
                    }
                    if rt.as_deref() == Some("u8") {
                        if let Expr::Str(ch, _) = lhs.as_ref() {
                            if ch.len() == 1 {
                                let r = self.render_expr(rhs, None);
                                return format!("{}u8 {mapped_op} {r}", ch.as_bytes()[0]);
                            }
                        }
                    }
                }
                let is_cmp = matches!(*op, "===" | "!==" | "==" | "!=" | "<" | "<=" | ">" | ">=");
                let op_exp = if is_cmp {
                    None
                } else if *op == "=" {
                    self.infer_type(lhs)
                } else {
                    expected_ty.map(str::to_owned)
                };
                let l = self.render_expr(lhs, if is_cmp { None } else { expected_ty });
                let r = self.render_expr(rhs, op_exp.as_deref());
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
            Expr::New(callee, type_args, args, _) => {
                let cname = self.render_expr(callee, None);
                if matches!(cname.as_str(), "Map" | "Set") {
                    return if !type_args.is_empty() {
                        let ts: Vec<String> = type_args.iter().map(|t| map_ts_type(t)).collect();
                        format!("{cname}.<{}>.new()", ts.join(", "))
                    } else {
                        format!("{cname}.new()")
                    };
                }
                let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                format!("{cname}.new({})", rendered.join(", "))
            }
            Expr::Index(base, idx, _) => {
                let bty = self.infer_type(base);
                let mut b = self.render_expr(base, None);
                if matches!(bty.as_deref(), Some("str" | "String")) {
                    b.push_str(".as_bytes()");
                }
                let idx_ty = self.infer_type(idx);
                let i = match (idx.as_ref(), idx_ty.as_deref()) {
                    (_, Some("usize")) => self.render_expr(idx, Some("usize")),
                    (Expr::Num(raw, _), _) if !raw.contains('.') && !raw.ends_with('n') => {
                        format!("{}usize", raw.replace('_', ""))
                    }
                    _ => format!("({}).trunc_i32().to_usize()", self.render_expr(idx, None)),
                };
                format!("{b}[{i}]")
            }
            Expr::Member {
                base,
                field,
                optional,
                line,
            } => {
                if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Math") {
                    match field.as_str() {
                        "PI" => return "3.141592653589793".to_owned(),
                        "E" => return "2.718281828459045".to_owned(),
                        _ => {}
                    }
                }
                if let Expr::Ident(var_name, _) = base.as_ref() {
                    if let Some(bound) = self.narrowed_union.get(&safe_ident(var_name)) {
                        let sf = safe_ident(field);
                        if bound.contains(&sf) {
                            return sf;
                        }
                    }
                }
                if *optional {
                    if let Some(bty) = self.infer_type(base) {
                        if let Some(inner) = bty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
                            let sf = safe_ident(field);
                            let known_field = self
                                .struct_shapes
                                .get(inner)
                                .is_some_and(|fs| fs.iter().any(|(k, _)| *k == sf));
                            if known_field {
                                let b = self.render_expr(base, None);
                                let tmp = self.next_tmp("opt");
                                return format!("match {b} {{ Some({tmp}) => Some({tmp}.{sf}), None => None }}");
                            }
                        }
                    }
                    self.em.diag("M_TS_OPTIONAL_CHAIN", *line, "verify optional chaining `?.` Option match");
                }
                let bty = self.infer_type(base);
                let b = self.render_expr(base, None);
                if field == "length" || field == "size" {
                    return if matches!(expected_ty, Some("f64")) || expected_ty.is_none() {
                        format!("{b}.len().to_f64()")
                    } else {
                        format!("{b}.len()")
                    };
                }
                let sf = safe_ident(field);
                if let Some(ref bt) = bty {
                    if let Some((_, variants)) = self.union_defs.get(bt).cloned() {
                        let matching: Vec<(String, String)> = variants
                            .iter()
                            .filter_map(|(tag, vfields)| {
                                vfields
                                    .iter()
                                    .find(|(fk, _)| safe_ident(fk) == sf)
                                    .map(|(_, fty)| (safe_ident(tag), map_ts_type(fty)))
                            })
                            .collect();
                        if matching.len() == 1 {
                            let (vtag, fty) = &matching[0];
                            let def = lower::ts_default_value(fty);
                            return format!("match {b} {{ {bt}.{vtag} {{ {sf} }} => {sf}, _ => {def} }}");
                        }
                    }
                }
                if bty.as_deref().is_some_and(|t| self.class_getters.get(t).is_some_and(|gs| gs.contains(&sf))) {
                    return format!("{b}.{sf}()");
                }
                format!("{b}.{sf}")
            }
        }
    }

    fn render_call(&mut self, callee: &Expr, args: &[Expr], _line: usize) -> String {
        if let Expr::Member { base, field, .. } = callee {
            if matches!(base.as_ref(), Expr::Ident(n, _) if n == "console") && field == "log" {
                if args.len() <= 1 {
                    let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                    return format!("println({})", rendered.join(", "));
                }
                let mut out = "{ ".to_owned();
                let mut tmps = Vec::with_capacity(args.len());
                for a in args {
                    let tmp = self.next_tmp("p");
                    let ty = self.infer_type(a);
                    let v = self.render_expr(a, None);
                    let borrow = if ty.as_deref() == Some("String") && matches!(a, Expr::Ident(..) | Expr::Member { .. }) {
                        format!("({v}).as_str()")
                    } else {
                        v
                    };
                    out.push_str(&format!("let {tmp} = {borrow}; "));
                    tmps.push(tmp);
                }
                for (i, tmp) in tmps.iter().enumerate() {
                    if i > 0 {
                        out.push_str("print(\" \"); ");
                    }
                    out.push_str(&format!("print(\"{{{tmp}}}\"); "));
                }
                out.push_str("println(\"\") }");
                return out;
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
                        "floor" | "ceil" | "round" | "sqrt" | "abs" | "sin" | "cos"
                        | "tan" | "asin" | "acos" | "atan" | "exp" | "log" | "log2" => {
                            return format!("({a}).{field}()");
                        }
                        "trunc" => return format!("{{ let _ts_tr = ({a}); if _ts_tr < 0.0 {{ _ts_tr.ceil() }} else {{ _ts_tr.floor() }} }}"),
                        "sign" => return format!("{{ let _ts_sg = {a}; if _ts_sg > 0.0 {{ 1.0 }} else if _ts_sg < 0.0 {{ -1.0 }} else {{ _ts_sg }} }}"),
                        _ => {}
                    }
                } else if args.len() == 2 {
                    let a = self.render_expr(&args[0], Some("f64"));
                    let b = self.render_expr(&args[1], Some("f64"));
                    match field.as_str() {
                        "pow" | "atan2" | "hypot" => return format!("({a}).{field}({b})"),
                        _ => {}
                    }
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
            if let Some(lowered) = self.try_render_method_call(base, field, args, None) {
                return lowered;
            }
        }
        let c = self.render_expr(callee, None);
        let (ptypes, pmuts, defaults, rest_idx) = match callee {
            Expr::Ident(n, _) => {
                let key = safe_ident(n);
                (
                    self.fn_param_types.get(&key).cloned().unwrap_or_default(),
                    self.fn_mut_params.get(&key).cloned().unwrap_or_default(),
                    self.fn_defaults.get(&key).cloned().unwrap_or_default(),
                    self.fn_rest_idx.get(&key).copied().flatten(),
                )
            }
            _ => (Vec::new(), Vec::new(), Vec::new(), None),
        };
        let mut rendered = Vec::new();
        if let Some(ri) = rest_idx {
            for i in 0..ri {
                let exp = ptypes.get(i).map(String::as_str);
                let val = if let Some(a) = args.get(i) {
                    self.render_call_arg(a, exp)
                } else if let Some(Some(def)) = defaults.get(i) {
                    self.render_call_arg(def, exp)
                } else {
                    "None".to_owned()
                };
                rendered.push(if pmuts.get(i).copied().unwrap_or(false) && !val.starts_with("mut ") {
                    format!("mut {val}")
                } else {
                    val
                });
            }
            let rty = ptypes.get(ri).map(String::as_str).unwrap_or("Vec<f64>");
            let elem_ty = rty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')).unwrap_or("f64");
            if args.len() <= ri {
                rendered.push(format!("Vec.<{elem_ty}>.new()"));
            } else {
                let tmp = self.next_tmp("rest");
                let mut pack = format!("{{ let mut {tmp}: {rty} = Vec.new(); ");
                for a in &args[ri..] {
                    pack.push_str(&format!("{tmp}.push({}); ", self.render_expr(a, Some(elem_ty))));
                }
                pack.push_str(&format!("{tmp} }}"));
                rendered.push(pack);
            }
        } else {
            let total = args.len().max(defaults.len());
            for i in 0..total {
                let exp = ptypes.get(i).map(String::as_str);
                let val = if let Some(a) = args.get(i) {
                    self.render_call_arg(a, exp)
                } else if let Some(Some(def)) = defaults.get(i) {
                    self.render_call_arg(def, exp)
                } else {
                    break;
                };
                rendered.push(if pmuts.get(i).copied().unwrap_or(false) && !val.starts_with("mut ") {
                    format!("mut {val}")
                } else {
                    val
                });
            }
        }
        format!("{c}({})", rendered.join(", "))
    }

    fn render_call_arg(&mut self, expr: &Expr, expected: Option<&str>) -> String {
        let inferred = self.infer_type(expr);
        let val = self.render_expr(expr, expected);
        if let Some(inner) = expected.and_then(|t| t.strip_prefix("Option<")?.strip_suffix('>')) {
            if !matches!(expr, Expr::Null(_) | Expr::Undefined(_))
                && !inferred.as_deref().is_some_and(|t| t.starts_with("Option<"))
                && (inferred.as_deref() == Some(inner) || val != "None")
            {
                return format!("Some({val})");
            }
        }
        val
    }
}

fn stmt_contains_break(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Break(_) => true,
        Stmt::Block(ss, _) | Stmt::Decls(ss) => ss.iter().any(stmt_contains_break),
        Stmt::If { then_s, else_s, .. } => {
            stmt_contains_break(then_s) || else_s.as_deref().is_some_and(stmt_contains_break)
        }
        Stmt::Try { try_body, catch_body, finally_body, .. } => {
            try_body.iter().any(stmt_contains_break)
                || catch_body.iter().any(stmt_contains_break)
                || finally_body.iter().any(stmt_contains_break)
        }
        _ => false,
    }
}

fn returns_template(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(Some(Expr::Template(..)), _) => true,
        Stmt::Return(Some(Expr::Call(callee, _, _)), _)
            if matches!(
                callee.as_ref(),
                Expr::Member { field, .. }
                    if matches!(field.as_str(), "toUpperCase" | "toLowerCase" | "repeat" | "join")
            ) =>
        {
            true
        }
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
                match l.as_ref() {
                    Expr::Ident(n, _) => {
                        out.insert(safe_ident(n));
                    }
                    Expr::Member { base, .. } => {
                        if let Expr::Ident(n, _) = base.as_ref() {
                            out.insert(if n == "this" { "self".to_owned() } else { safe_ident(n) });
                        }
                    }
                    Expr::Index(base, _, _) => {
                        if let Expr::Ident(n, _) = base.as_ref() {
                            out.insert(safe_ident(n));
                        }
                    }
                    _ => {}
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
                    "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "set" | "add" | "delete" | "clear"
                ) || fn_mut_params.contains_key(&format!(".{}", safe_ident(field)))
                {
                    if let Expr::Ident(n, _) = base.as_ref() {
                        out.insert(if n == "this" { "self".to_owned() } else { safe_ident(n) });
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
