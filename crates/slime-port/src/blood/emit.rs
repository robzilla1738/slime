//! Blood-to-Slime emitter converting `needs` -> `uses`, `fails` -> `Result`,
//! `@overflow(wrap)` -> `.wrapping_*`, `@derive(std.SoA)` -> typed SoA structs,
//! and pre-scanning reassigned `let` bindings into `let mut`.

mod intrinsics;
use super::imports::{Exports, Module};
use crate::blood::ast::{
    Attr, BloodFile, Expr, FnDecl, Item, Pattern, Stmt, StructDecl, TypeExpr,
};
use crate::common::{
    escape_slime_string, map_blood_capability, safe_ident, sanitize_block_comment, PortEmitter,
    SourceComment,
};
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

struct BloodCtx<'a> {
    helpers: BTreeMap<String, String>,
    exports: &'a Exports<'a>,
    namespace: &'a [String],
    own: BTreeSet<String>,
    required: BTreeMap<String, String>,
    em: PortEmitter,
    /// Structs marked `@derive(..., std.SoA)` mapped to `(field_name, field_type)`.
    soa_structs: BTreeMap<String, Vec<(String, String)>>,
    /// Functions returning `Result` because they had a Blood `fails { ... }` clause.
    fails_fns: BTreeSet<String>,
    /// True when the active function carries `@overflow(wrap)`.
    wrapping_ops: bool,
    /// True when the active function had a Blood `fails { ... }` clause.
    in_fails_fn: bool,
    /// Local bindings known to be mutated (reassigned, compound-assigned, passed `mut`, or mutated via field/index/push/truncate).
    mut_locals: BTreeSet<String>,
    /// Local variable simplified types (e.g. `u32`, `u64`, `f32`, `Vec<f32>`, `ParticleSoA`).
    local_types: Vec<BTreeMap<String, String>>,
    /// Local bindings that are zero-copy `world.view_of()` / `world.view_of_mut()` aliases of an SoA struct.
    view_aliases: BTreeMap<String, String>,
    /// Known function return types for inference.
    fn_ret_types: BTreeMap<String, String>,
    /// Known struct field types `(struct_name, field_name) -> type`.
    struct_fields: BTreeMap<(String, String), String>,
    /// Parameter types of known functions for literal suffix & `usize` conversion.
    fn_param_types: BTreeMap<String, Vec<String>>,
    /// Parameter mut flags of known functions.
    fn_param_muts: BTreeMap<String, Vec<bool>>,
    /// Active function's declared return type text (for typing tail expressions).
    cur_ret_ty: Option<String>,
    /// Expected type passed to the innermost call (used to avoid redundant `.len().to_u64().to_usize()`).
    in_usize_ctx: bool,
    /// In-test-file flag.
    in_test_file: bool,
}

/// Emits a parsed `BloodFile` into a `PortModule`.
pub fn emit_file(
    file: &BloodFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
) -> PortModule {
    emit_linked(file, comments, capacity_hint, path_label, is_test_file, &Exports::default(), &[])
}

pub(super) fn emit_linked(
    file: &BloodFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
    exports: &Exports,
    tests: &[&Module],
) -> PortModule {
    let comments_total = comments.len() + tests.iter().map(|t| t.comments.len()).sum::<usize>();
    let items = || file.items.iter().chain(tests.iter().flat_map(|m| m.file.items.iter()));
    let mut ctx = BloodCtx {
        helpers: BTreeMap::new(),
        exports,
        namespace: file.namespace.as_deref().unwrap_or_default(),
        own: items().filter_map(|item| match item {
            Item::Fn(f) => Some(f.name.clone()),
            Item::Const(c) => Some(c.name.clone()),
            _ => None,
        }).collect(),
        required: BTreeMap::new(),
        em: PortEmitter::new(comments, capacity_hint),
        soa_structs: BTreeMap::new(),
        fails_fns: BTreeSet::new(),
        wrapping_ops: false,
        in_fails_fn: false,
        mut_locals: BTreeSet::new(),
        local_types: vec![BTreeMap::new()],
        view_aliases: BTreeMap::new(),
        fn_ret_types: BTreeMap::new(),
        struct_fields: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        fn_param_muts: BTreeMap::new(),
        cur_ret_ty: None,
        in_usize_ctx: false,
        in_test_file: is_test_file,
    };

    // Pass 1: index SoA structs, field types, and function signatures.
    for item in items() {
        if let Item::Use { targets, .. } = item {
            for binding in targets.iter().flat_map(|target| exports.resolve(target)) {
                ctx.index_item(binding.item, Some(&binding.name));
            }
        } else {
            ctx.index_item(item, None);
        }
    }

    if let Some(ns) = &file.namespace {
        ctx.em.flush_comments_before(1);
        ctx.em
            .writeln(&format!("// Blood namespace: {}", ns.join(".")));
        ctx.em.writeln("");
    }

    for item in &file.items {
        ctx.emit_item(item, exports);
    }
    ctx.em.flush_remaining_comments();
    for module in tests {
        ctx.in_test_file = module.is_test_file;
        ctx.em.comments.extend_from_slice(&module.comments);
        for item in &module.file.items {
            ctx.emit_item(item, exports);
        }
        ctx.em.flush_remaining_comments();
    }
    for body in ctx.helpers.values() {
        ctx.em.writeln(body);
    }
    let imports = ctx.required.into_iter()
        .map(|(source, local)| format!("use {source} as {local}\n"))
        .collect::<String>();
    ctx.em.out.insert_str(0, &imports);

    PortModule {
        lang: SourceLang::Blood,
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

fn has_attr(attrs: &[Attr], name: &str) -> bool {
    attrs.iter().any(|a| a.name == name)
}

fn has_soa_derive(attrs: &[Attr]) -> bool {
    attrs
        .iter()
        .any(|a| a.name == "derive" && a.args.iter().any(|arg| arg.ends_with("SoA")))
}

fn is_overflow_wrap(attrs: &[Attr]) -> bool {
    attrs
        .iter()
        .any(|a| a.name == "overflow" && a.args.iter().any(|arg| arg == "wrap"))
}

fn fmt_type_static(ty: &TypeExpr, soa_names: &BTreeSet<String>) -> String {
    match ty {
        TypeExpr::Number(n) => n.clone(),
        TypeExpr::Array(elem, n) => format!("[{}; {n}]", fmt_type_static(elem, soa_names)),
        TypeExpr::Unit => "()".to_owned(),
        TypeExpr::Slice(elem) => format!("[{}]", fmt_type_static(elem, soa_names)),
        TypeExpr::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|t| fmt_type_static(t, soa_names)).collect();
            format!("({})", parts.join(", "))
        }
        TypeExpr::Path { segments, args } => {
            if segments.len() >= 2 && segments[1] == "SoA" {
                return format!("{}SoA", safe_ident(&segments[0]));
            }
            let base = if segments.first().is_some_and(|s| s == "std") && segments.len() > 1 {
                segments[1..].iter().map(|s| safe_ident(s)).collect::<Vec<_>>().join(".")
            } else {
                segments.iter().map(|s| safe_ident(s)).collect::<Vec<_>>().join(".")
            };
            let base = match base.as_str() {
                "rand.Rng" => "_BloodRng".to_owned(),
                "Bytes" | "bytes.Bytes" => "Vec<u8>".to_owned(),
                other => other.to_owned(),
            };
            if args.is_empty() {
                if soa_names.contains(&base) {
                    return base;
                }
                base
            } else {
                let a: Vec<String> = args.iter().map(|t| fmt_type_static(t, soa_names)).collect();
                match (base.as_str(), a.as_slice()) {
                    ("simd", [elem, lanes]) if matches!(elem.as_str(), "u8" | "bool")
                        && matches!(lanes.as_str(), "16" | "32") => format!("_Blood_{elem}x{lanes}"),
                    _ => format!("{base}<{}>", a.join(", ")),
                }
            }
        }
    }
}

impl BloodCtx<'_> {
    fn index_item(&mut self, item: &Item, alias: Option<&str>) {
        match item {
            Item::Struct(st) => {
                let fields: Vec<(String, String)> = st
                    .fields
                    .iter()
                    .map(|f| (safe_ident(alias.unwrap_or(&f.name)), fmt_type_static(&f.ty, &BTreeSet::new())))
                    .collect();
                for (fname, fty) in &fields {
                    self.struct_fields
                        .insert((safe_ident(alias.unwrap_or(&st.name)), fname.clone()), fty.clone());
                }
                if has_soa_derive(&st.attrs) {
                    self.soa_structs.insert(safe_ident(alias.unwrap_or(&st.name)), fields);
                }
            }
            Item::Fn(f) => {
                let fname = safe_ident(alias.unwrap_or(&f.name));
                if !f.fails.is_empty() {
                    self.fails_fns.insert(fname.clone());
                }
                if let Some(rt) = &f.ret_ty {
                    self.fn_ret_types
                        .insert(fname.clone(), fmt_type_static(rt, &BTreeSet::new()));
                }
                let ptypes = f
                    .params
                    .iter()
                    .map(|p| {
                        p.ty.as_ref()
                            .map(|t| fmt_type_static(t, &BTreeSet::new()))
                            .unwrap_or_default()
                    })
                    .collect();
                self.fn_param_types.insert(fname.clone(), ptypes);
                self.fn_param_muts
                    .insert(fname, f.params.iter().map(|p| p.is_mut).collect());
            }
            _ => {}
        }
    }

    fn emit_item(&mut self, item: &Item, exports: &Exports) {
        match item {
            Item::Struct(st) => {
                self.em.flush_comments_before(st.line);
                self.emit_struct(st);
            }
            Item::Enum(en) => {
                self.em.flush_comments_before(en.line);
                if has_attr(&en.attrs, "derive") {
                    self.em.writeln("@copy");
                }
                let vis = if en.is_pub { "pub " } else { "" };
                let gens = if en.generics.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", en.generics.join(", "))
                };
                self.em.writeln(&format!("{vis}enum {}{gens} {{", safe_ident(&en.name)));
                self.em.indent += 1;
                for v in &en.variants {
                    if !v.tuple_fields.is_empty() {
                        let fs: Vec<String> = v
                            .tuple_fields
                            .iter()
                            .map(|t| self.fmt_type(t))
                            .collect();
                        self.em.writeln(&format!("{}({}),", safe_ident(&v.name), fs.join(", ")));
                    } else if !v.struct_fields.is_empty() {
                        let fs: Vec<String> = v
                            .struct_fields
                            .iter()
                            .map(|f| format!("{}: {}", safe_ident(&f.name), self.fmt_type(&f.ty)))
                            .collect();
                        self.em.writeln(&format!("{} {{ {} }},", safe_ident(&v.name), fs.join(", ")));
                    } else {
                        self.em.writeln(&format!("{},", safe_ident(&v.name)));
                    }
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::Fn(f) => {
                self.em.flush_comments_before(f.line);
                self.emit_fn(f, false);
            }
            Item::Const(c) => {
                self.em.flush_comments_before(c.line);
                let vis = if c.is_pub { "pub " } else { "" };
                let ty_s = self.fmt_type(&c.ty);
                let val_s = self.render_expr(&c.value, Some(&ty_s));
                self.em
                    .writeln(&format!("{vis}const {}: {ty_s} = {val_s}", safe_ident(&c.name)));
                self.em.writeln("");
            }
            Item::Use { targets, is_pub, line } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_pub { "pub " } else { "" };
                for target in targets {
                    let bindings = exports.resolve(target);
                    if bindings.is_empty() {
                        let mut path = target.path.join(".");
                        if let Some(alias) = &target.alias { path.push_str(&format!(" as {alias}")); }
                        self.em.writeln(&format!("// blood import: {path}"));
                        self.em.diag("M_BLOOD_IMPORT", *line, format!("verify import `{path}`"));
                    }
                    for binding in bindings {
                        let alias = target.alias.as_deref().map(|a| format!(" as {}", safe_ident(a))).unwrap_or_default();
                        self.em.writeln(&format!("{vis}use {}{alias}", binding.source));
                    }
                }
            }
            Item::Test(t) | Item::Property(t) => {
                let is_prop = matches!(item, Item::Property(_));
                self.em.flush_comments_before(t.line);
                self.em.enter_fn(format!("test:{}", t.name));
                if is_prop {
                    self.em.diag(
                        "M_BLOOD_PROPERTY",
                        t.line,
                        format!("property `{}` requires manual forall/generator migration", t.name),
                    );
                }
                let uses_clause = self.map_needs_clause(&t.needs);
                self.em.writeln(&format!(
                    "test {}{uses_clause} {{",
                    escape_slime_string(&t.name)
                ));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.mut_locals = collect_mut_locals(&t.body);
                self.view_aliases.clear();
                self.wrapping_ops = false;
                self.in_fails_fn = false;
                self.cur_ret_ty = None;
                self.emit_stmts(&t.body, false);
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
                self.em.exit_fn(t.line, true);
            }
            Item::Impl(imp) => {
                self.em.flush_comments_before(imp.line);
                let header = match &imp.trait_name {
                    Some(tr) => format!("impl {tr} for {} {{", self.fmt_type(&imp.target)),
                    None => format!("impl {} {{", self.fmt_type(&imp.target)),
                };
                self.em.writeln(&header);
                self.em.indent += 1;
                for m in &imp.methods {
                    self.emit_fn(m, true);
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::Unsupported {
                kind,
                name,
                raw,
                line,
                is_trusted,
            } => {
                self.em.flush_comments_before(*line);
                let code = match kind.as_str() {
                    "handler" => "M_BLOOD_HANDLER",
                    "extern" => "M_BLOOD_EXTERN",
                    "unsafe" => "M_BLOOD_UNSAFE",
                    "comptime" => "M_BLOOD_COMPTIME",
                    _ => "M_BLOOD_UNSUPPORTED",
                };
                self.em.diag(
                    code,
                    *line,
                    format!("unsupported Blood `{kind}` declaration `{name}`"),
                );
                if *is_trusted {
                    self.em.emit_obligation(
                        "blood",
                        "ffi_boundary",
                        *line,
                        &format!("{kind} {name}"),
                        "Validate foreign signature, lifetime, and trap behavior before use.",
                    );
                }
                self.em.writeln(&format!(
                    "/* blood {kind} {}: {} */",
                    name,
                    sanitize_block_comment(raw)
                ));
            }
        }
    }

    fn emit_struct(&mut self, st: &StructDecl) {
        let name = safe_ident(&st.name);
        if has_attr(&st.attrs, "derive") {
            self.em.writeln("@copy");
        }
        let vis = if st.is_pub { "pub " } else { "" };
        let gens = if st.generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", st.generics.join(", "))
        };
        self.em.writeln(&format!("{vis}struct {name}{gens} {{"));
        self.em.indent += 1;
        for f in &st.fields {
            let fvis = if f.is_pub { "pub " } else { "" };
            self.em
                .writeln(&format!("{fvis}{}: {},", safe_ident(&f.name), self.fmt_type(&f.ty)));
        }
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");

        // Synthesize typed SoA container struct + helpers for `@derive(..., std.SoA)`.
        if let Some(fields) = self.soa_structs.get(&name).cloned() {
            let soa = format!("{name}SoA");
            self.em.writeln(&format!("{vis}struct {soa} {{"));
            self.em.indent += 1;
            for (fname, fty) in &fields {
                self.em.writeln(&format!("pub {fname}: Vec<{fty}>,"));
            }
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.writeln("");
            self.em.writeln(&format!("impl {soa} {{"));
            self.em.indent += 1;
            self.em
                .writeln(&format!("pub fn with_capacity(cap: usize) -> {soa} {{"));
            self.em.indent += 1;
            self.em.writeln(&format!("{soa} {{"));
            self.em.indent += 1;
            for (fname, fty) in &fields {
                self.em
                    .writeln(&format!("{fname}: Vec.<{fty}>.with_capacity(cap),"));
            }
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em
                .writeln(&format!("pub fn push(mut self, row: {name}) {{"));
            self.em.indent += 1;
            for (fname, _) in &fields {
                self.em.writeln(&format!("self.{fname}.push(row.{fname})"));
            }
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.writeln("pub fn truncate(mut self, new_len: usize) {");
            self.em.indent += 1;
            for (fname, _) in &fields {
                self.em.writeln(&format!("self.{fname}.truncate(new_len)"));
            }
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.writeln("");
        }
    }

    fn map_needs_clause(&mut self, needs: &[String]) -> String {
        if needs.is_empty() {
            return String::new();
        }
        let mut mapped = Vec::new();
        for cap in needs {
            let m = map_blood_capability(cap);
            self.em.capabilities.insert(m.clone());
            if !mapped.contains(&m) {
                mapped.push(m);
            }
        }
        format!(" uses {{ {} }}", mapped.join(", "))
    }

    fn emit_fn(&mut self, f: &FnDecl, in_impl: bool) {
        let fname = safe_ident(&f.name);
        self.em.enter_fn(fname.clone());

        if has_attr(&f.attrs, "export") && !in_impl {
            self.em.writeln("@export");
        }
        if has_attr(&f.attrs, "budget") {
            self.em.writeln("@no_alloc");
        }

        let vis = if f.is_pub { "pub " } else { "" };
        let gens = if f.generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", f.generics.join(", "))
        };
        let mut params_out = Vec::new();
        let mut scope = BTreeMap::new();
        let mut pre_mut = f.body.as_ref().map(|b| collect_mut_locals(b)).unwrap_or_default();

        for p in &f.params {
            let pname = safe_ident(&p.name);
            let mut pmut = p.is_mut;
            if let Some(ty) = &p.ty {
                let ts = self.fmt_type(ty);
                // Blood allows `let`/`param` mutation on slice/Vec handles and SoA views.
                if pre_mut.contains(&pname) && (ts.starts_with('[') || ts.starts_with("Vec<") || ts.ends_with("SoA")) {
                    pmut = true;
                }
                self.declare_type(&ts);
                scope.insert(pname.clone(), ts.clone());
                let kw = if p.is_take {
                    "take "
                } else if pmut {
                    "mut "
                } else {
                    ""
                };
                params_out.push(format!("{kw}{pname}: {ts}"));
            } else {
                let kw = if pmut { "mut " } else { "" };
                params_out.push(format!("{kw}{pname}"));
            }
        }

        // Convert Blood `fails { E }` to Slime `Result<T, E>`.
        let ok_ty = f
            .ret_ty
            .as_ref()
            .map(|t| self.fmt_type(t))
            .unwrap_or_else(|| "()".to_owned());
        self.declare_type(&ok_ty);
        let (ret_clause, in_fails) = if !f.fails.is_empty() {
            self.em.result_conversions += 1;
            let err_ty = if f.fails.len() == 1 {
                leaf_error_type(&f.fails[0])
            } else {
                self.em.diag(
                    "M_BLOOD_MULTI_FAILS",
                    f.line,
                    format!("function `{fname}` has multiple `fails` error types: {}", f.fails.join(", ")),
                );
                leaf_error_type(&f.fails[0])
            };
            (format!(" -> Result<{ok_ty}, {err_ty}>"), true)
        } else if ok_ty == "()" {
            (String::new(), false)
        } else {
            (format!(" -> {ok_ty}"), false)
        };

        let uses_clause = self.map_needs_clause(&f.needs);

        self.em.writeln(&format!(
            "{vis}fn {fname}{gens}({}){ret_clause}{uses_clause} {{",
            params_out.join(", ")
        ));
        self.em.indent += 1;

        if let Some(body) = &f.body {
            // Re-seed mut_locals from param `mut` as well.
            for p in &f.params {
                if p.is_mut {
                    pre_mut.insert(safe_ident(&p.name));
                }
            }
            let prev_wrap = self.wrapping_ops;
            let prev_fails = self.in_fails_fn;
            let prev_mut = std::mem::replace(&mut self.mut_locals, pre_mut);
            let prev_ret = self.cur_ret_ty.replace(ok_ty);
            let prev_aliases = std::mem::take(&mut self.view_aliases);
            self.wrapping_ops = is_overflow_wrap(&f.attrs);
            self.in_fails_fn = in_fails;
            self.local_types.push(scope);

            self.emit_stmts(body, f.ret_ty.is_some() || in_fails);

            self.local_types.pop();
            self.wrapping_ops = prev_wrap;
            self.in_fails_fn = prev_fails;
            self.mut_locals = prev_mut;
            self.cur_ret_ty = prev_ret;
            self.view_aliases = prev_aliases;
        }

        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        self.em.exit_fn(f.line, self.in_test_file && fname.starts_with("test_"));
    }

    fn fmt_type(&self, ty: &TypeExpr) -> String {
        let soa_names: BTreeSet<String> = self.soa_structs.keys().cloned().collect();
        fmt_type_static(ty, &soa_names)
    }

    fn bind_local(&mut self, name: &str, ty: String) {
        self.declare_type(&ty);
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

    fn emit_stmts(&mut self, stmts: &[Stmt], wrap_tail_ok: bool) {
        for (idx, stmt) in stmts.iter().enumerate() {
            let is_last = idx + 1 == stmts.len();
            self.emit_stmt(stmt, is_last && wrap_tail_ok);
        }
        if stmts.is_empty() && wrap_tail_ok && self.in_fails_fn {
            self.em.writeln("Ok(())");
        }
    }

    fn emit_stmt(&mut self, stmt: &Stmt, is_tail: bool) {
        match stmt {
            Stmt::Let {
                pat,
                ty,
                init,
                line,
            } => {
                self.em.flush_comments_before(*line);
                // Collapse `let cols: Particle.SoA.View = world.view_of_mut()` into zero-copy alias.
                if let (Pattern::Ident(vname), Expr::Call { callee, args, .. }) = (pat, init) {
                    if args.is_empty() {
                        if let Expr::Field(base, meth, _) = callee.as_ref() {
                            if matches!(meth.as_str(), "view_of" | "view_of_mut") {
                                if let Expr::Ident(target, _) = base.as_ref() {
                                    let tname = safe_ident(target);
                                    if self.lookup_type(&tname).is_some_and(|t| t.ends_with("SoA")) {
                                        let v = safe_ident(vname);
                                        self.view_aliases.insert(v.clone(), tname.clone());
                                        if let Some(t) = self.lookup_type(&tname) {
                                            self.bind_local(&v, t);
                                        }
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
                let ty_s = ty.as_ref().map(|t| self.fmt_type(t));
                let init_s = self.render_expr(init, ty_s.as_deref());
                match pat {
                    Pattern::Ident(name) => {
                        let sname = safe_ident(name);
                        let is_mut = self.mut_locals.contains(&sname);
                        let mut_kw = if is_mut { "mut " } else { "" };
                        let inferred = ty_s
                            .clone()
                            .or_else(|| self.infer_expr_type(init))
                            .unwrap_or_default();
                        if !inferred.is_empty() {
                            self.bind_local(&sname, inferred);
                        }
                        if let Some(ts) = ty_s {
                            self.em.writeln(&format!("let {mut_kw}{sname}: {ts} = {init_s}"));
                        } else {
                            self.em.writeln(&format!("let {mut_kw}{sname} = {init_s}"));
                        }
                    }
                    Pattern::Tuple(elems) => {
                        let ret_parts = self
                            .infer_expr_type(init)
                            .and_then(|t| {
                                t.strip_prefix('(')
                                    .and_then(|s| s.strip_suffix(')'))
                                    .map(|inner| inner.split(',').map(|p| p.trim().to_owned()).collect::<Vec<_>>())
                            })
                            .unwrap_or_default();
                        let mut parts = Vec::new();
                        for (idx, e) in elems.iter().enumerate() {
                            if let Pattern::Ident(n) = e {
                                let sn = safe_ident(n);
                                if let Some(rt) = ret_parts.get(idx) {
                                    if !rt.is_empty() {
                                        self.bind_local(&sn, rt.clone());
                                    }
                                }
                                let kw = if self.mut_locals.contains(&sn) { "mut " } else { "" };
                                parts.push(format!("{kw}{sn}"));
                            } else {
                                parts.push(self.render_pattern(e));
                            }
                        }
                        self.em
                            .writeln(&format!("let ({}) = {init_s}", parts.join(", ")));
                    }
                    other => {
                        self.em
                            .writeln(&format!("let {} = {init_s}", self.render_pattern(other)));
                    }
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let target_ty = self.infer_expr_type(target);
                let lhs = self.render_expr(target, None);
                let rhs = self.render_expr(value, target_ty.as_deref());
                if *op == "+=" && self.wrapping_ops {
                    self.em.writeln(&format!("{lhs} = {lhs}.wrapping_add({rhs})"));
                } else if *op == "-=" && self.wrapping_ops {
                    self.em.writeln(&format!("{lhs} = {lhs}.wrapping_sub({rhs})"));
                } else if *op == "*=" && self.wrapping_ops {
                    self.em.writeln(&format!("{lhs} = {lhs}.wrapping_mul({rhs})"));
                } else {
                    self.em.writeln(&format!("{lhs} {op} {rhs}"));
                }
            }
            Stmt::Return(expr, line) => {
                self.em.flush_comments_before(*line);
                match expr {
                    Some(e) => {
                        let expected = self.cur_ret_ty.clone();
                        let s = self.render_expr(e, expected.as_deref());
                        if self.in_fails_fn {
                            self.em.writeln(&format!("return Ok({s})"));
                        } else {
                            self.em.writeln(&format!("return {s}"));
                        }
                    }
                    None => {
                        if self.in_fails_fn {
                            self.em.writeln("return Ok(())");
                        } else {
                            self.em.writeln("return");
                        }
                    }
                }
            }
            Stmt::Fail(expr, line) => {
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("return Err({s})"));
            }
            Stmt::Break(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("break");
            }
            Stmt::Continue(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("continue");
            }
            Stmt::Defer(expr, line) => {
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("defer {s}"));
            }
            Stmt::Assert(cond, msg, line) => {
                self.em.flush_comments_before(*line);
                let c = self.render_expr(cond, Some("bool"));
                match msg {
                    Some(m) => {
                        let ms = self.render_expr(m, Some("str"));
                        self.em.writeln(&format!("assert {c}, {ms}"));
                    }
                    None => self.em.writeln(&format!("assert {c}")),
                }
            }
            Stmt::For {
                is_mut,
                var,
                iter,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vname = safe_ident(var);
                let iter_s = self.render_for_iter(iter, &vname);
                let mut_kw = if *is_mut { "mut " } else { "" };
                self.em.writeln(&format!("for {mut_kw}{vname} in {iter_s} {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                if let Some(elem_ty) = self.infer_for_var_type(iter) {
                    self.bind_local(&vname, elem_ty);
                }
                self.emit_stmts(body, false);
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::While { cond, body, line } => {
                self.em.flush_comments_before(*line);
                // Lower `while expr is pat { body }` to `loop { match expr { pat => { body }, _ => break } }`.
                if let Expr::Is(scrut, pat, _) = cond {
                    let s = self.render_expr(scrut, None);
                    let p = self.render_pattern(pat);
                    self.em.writeln("loop {");
                    self.em.indent += 1;
                    self.em.writeln(&format!("match {s} {{"));
                    self.em.indent += 1;
                    self.em.writeln(&format!("{p} => {{"));
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    self.emit_stmts(body, false);
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("},");
                    self.em.writeln("_ => { break },");
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    return;
                }
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln(&format!("while {c} {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.emit_stmts(body, false);
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Expr(expr) => {
                self.em.flush_comments_before(expr.line());
                // Statement-position `if`/`match` stay multiline instead of squashed strings.
                if matches!(expr, Expr::If { .. } | Expr::Match { .. }) {
                    self.emit_block_expr(expr, is_tail);
                    return;
                }
                let expected = if is_tail {
                    self.cur_ret_ty.clone()
                } else {
                    None
                };
                let s = self.render_expr(expr, expected.as_deref());
                if is_tail && self.in_fails_fn {
                    self.em.writeln(&format!("Ok({s})"));
                } else {
                    self.em.writeln(&s);
                }
            }
        }
    }

    fn emit_block_expr(&mut self, expr: &Expr, is_tail: bool) {
        match expr {
            Expr::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln(&format!("if {c} {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.emit_stmts(then_body, is_tail);
                self.local_types.pop();
                self.em.indent -= 1;
                if let Some(el) = else_body {
                    match el.as_ref() {
                        Expr::If { .. } => {
                            let prefix = self.em.indent_str();
                            self.em.out.push_str(&format!("{prefix}}} else "));
                            self.emit_else_if(el, is_tail);
                        }
                        Expr::Block(estmts, _) => {
                            self.em.writeln("} else {");
                            self.em.indent += 1;
                            self.local_types.push(BTreeMap::new());
                            self.emit_stmts(estmts, is_tail);
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("}");
                        }
                        other => {
                            self.em.writeln("} else {");
                            self.em.indent += 1;
                            let ret = self.cur_ret_ty.clone();
                            let s = self.render_expr(other, ret.as_deref());
                            self.em.writeln(&s);
                            self.em.indent -= 1;
                            self.em.writeln("}");
                        }
                    }
                } else {
                    self.em.writeln("}");
                }
            }
            Expr::Match { scrutinee, arms, .. } => {
                let s = self.render_expr(scrutinee, None);
                let is_checked_opt = is_checked_int_expr(scrutinee);
                let scrut_ty = self.infer_expr_type(scrutinee);
                self.em.writeln(&format!("match {s} {{"));
                self.em.indent += 1;
                let tail_ret = if is_tail { self.cur_ret_ty.clone() } else { None };
                for arm in arms {
                    let p = if is_checked_opt {
                        render_option_pat(&self.render_pattern(&arm.pat))
                    } else {
                        self.render_pattern(&arm.pat)
                    };
                    let head = if let Some(g) = &arm.guard {
                        let gs = self.render_expr(g, Some("bool"));
                        format!("{p} if {gs}")
                    } else {
                        p
                    };
                    match &arm.body {
                        Expr::Block(bstmts, _) => {
                            self.em.writeln(&format!("{head} => {{"));
                            self.em.indent += 1;
                            let mut arm_scope = BTreeMap::new();
                            bind_match_pat_type(&arm.pat, scrut_ty.as_deref(), &mut arm_scope);
                            self.local_types.push(arm_scope);
                            self.emit_stmts(bstmts, is_tail);
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("},");
                        }
                        other => {
                            let b = self.render_expr(other, tail_ret.as_deref());
                            self.em.writeln(&format!("{head} => {b},"));
                        }
                    }
                }
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            other => {
                let tail_ret = if is_tail { self.cur_ret_ty.clone() } else { None };
                let s = self.render_expr(other, tail_ret.as_deref());
                self.em.writeln(&s);
            }
        }
    }

    fn emit_else_if(&mut self, expr: &Expr, is_tail: bool) {
        if let Expr::If {
            cond,
            then_body,
            else_body,
            ..
        } = expr
        {
            let c = self.render_expr(cond, Some("bool"));
            self.em.out.push_str(&format!("if {c} {{\n"));
            self.em.indent += 1;
            self.local_types.push(BTreeMap::new());
            self.emit_stmts(then_body, is_tail);
            self.local_types.pop();
            self.em.indent -= 1;
            if let Some(el) = else_body {
                match el.as_ref() {
                    Expr::If { .. } => {
                        let prefix = self.em.indent_str();
                        self.em.out.push_str(&format!("{prefix}}} else "));
                        self.emit_else_if(el, is_tail);
                    }
                    Expr::Block(estmts, _) => {
                        self.em.writeln("} else {");
                        self.em.indent += 1;
                        self.local_types.push(BTreeMap::new());
                        self.emit_stmts(estmts, is_tail);
                        self.local_types.pop();
                        self.em.indent -= 1;
                        self.em.writeln("}");
                    }
                    other => {
                        self.em.writeln("} else {");
                        self.em.indent += 1;
                        let ret = self.cur_ret_ty.clone();
                        let s = self.render_expr(other, ret.as_deref());
                        self.em.writeln(&s);
                        self.em.indent -= 1;
                        self.em.writeln("}");
                    }
                }
            } else {
                self.em.writeln("}");
            }
        }
    }

    fn render_for_iter(&mut self, iter: &Expr, _var: &str) -> String {
        if let Expr::Binary(op @ (".." | "..="), lo, hi, _) = iter {
            let hi_is_len = matches!(hi.as_ref(), Expr::Call { callee, args, .. } if args.is_empty() && matches!(callee.as_ref(), Expr::Field(_, m, _) if m == "len"));
            let hi_ty = if hi_is_len {
                Some("usize".to_owned())
            } else {
                self.infer_expr_type(hi)
            };
            let lo_ty = self.infer_expr_type(lo);
            let target_ty = hi_ty.as_deref().or(lo_ty.as_deref());
            let prev_u = self.in_usize_ctx;
            self.in_usize_ctx = target_ty == Some("usize");
            let lo_s = self.render_expr(lo, target_ty);
            let hi_s = self.render_expr(hi, target_ty);
            self.in_usize_ctx = prev_u;
            return format!("{lo_s}{op}{hi_s}");
        }
        self.render_expr(iter, None)
    }

    fn infer_for_var_type(&self, iter: &Expr) -> Option<String> {
        if let Expr::Binary(".." | "..=", lo, hi, _) = iter {
            if matches!(hi.as_ref(), Expr::Call { callee, args, .. } if args.is_empty() && matches!(callee.as_ref(), Expr::Field(_, m, _) if m == "len")) {
                return Some("usize".to_owned());
            }
            return self.infer_expr_type(hi).or_else(|| self.infer_expr_type(lo));
        }
        if let Some(t) = self.infer_expr_type(iter) {
            if let Some(inner) = t.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                return Some(inner.to_owned());
            }
            if let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                return Some(inner.split(';').next()?.to_owned());
            }
        }
        None
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Ident(n, _) => self.lookup_type(&safe_ident(n)),
            Expr::Float(s, _) => {
                if s.ends_with("f64") {
                    Some("f64".to_owned())
                } else {
                    Some("f32".to_owned())
                }
            }
            Expr::Int(s, _) => {
                for suf in ["u128", "i128", "u64", "i64", "u32", "i32", "u16", "i16", "u8", "i8", "usize", "isize"] {
                    if s.ends_with(suf) {
                        return Some(suf.to_owned());
                    }
                }
                None
            }
            Expr::Bool(_, _) => Some("bool".to_owned()),
            Expr::Str(_, _) => Some("str".to_owned()),
            Expr::Char(_, _) => Some("u8".to_owned()),
            Expr::Field(base, field, _) => {
                if let Some(bt) = self.infer_expr_type(base) {
                    let clean = bt.strip_suffix("SoA").unwrap_or(&bt);
                    if let Some(ft) = self.struct_fields.get(&(clean.to_owned(), safe_ident(field))) {
                        return if bt.ends_with("SoA") {
                            Some(format!("Vec<{ft}>"))
                        } else {
                            Some(ft.clone())
                        };
                    }
                }
                if let (Expr::Ident(a, _), "MAX" | "MIN") = (base.as_ref(), field.as_str()) {
                    if is_int_type_name(a) {
                        return Some(a.clone());
                    }
                }
                if let Expr::Field(std_id, tname, _) = base.as_ref() {
                    if matches!(std_id.as_ref(), Expr::Ident(s, _) if s == "std")
                        && is_int_type_name(tname)
                        && matches!(field.as_str(), "MAX" | "MIN")
                    {
                        return Some(tname.clone());
                    }
                }
                None
            }
            Expr::Index(base, idx, _) => {
                if matches!(idx.as_ref(), Expr::Binary(".." | "..=", ..)) { return self.infer_expr_type(base); }
                let bt = self.infer_expr_type(base)?;
                bt.strip_prefix("Vec<")
                    .and_then(|s| s.strip_suffix('>'))
                    .or_else(|| bt.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
                    .map(|s| s.split(';').next().unwrap_or(s).to_owned())
            }
            Expr::Call { callee, type_args, .. } => {
                if let Some(ty) = self.builtin_type(callee) { return Some(ty); }
                if let Expr::Field(_, meth, _) = callee.as_ref() {
                    match meth.as_str() {
                        "len" => {
                            return Some(if self.in_usize_ctx {
                                "usize".to_owned()
                            } else {
                                "u64".to_owned()
                            });
                        }
                        "to_u64" => return Some("u64".to_owned()),
                        "to_i64" => return Some("i64".to_owned()),
                        "to_u32" => return Some("u32".to_owned()),
                        "to_i32" | "trunc_i32" => return Some("i32".to_owned()),
                        "to_usize" => return Some("usize".to_owned()),
                        "to_f32" => return Some("f32".to_owned()),
                        "to_f64" => return Some("f64".to_owned()),
                        "to_bits" => return Some("u32".to_owned()),
                        "with_capacity" => {
                            if let Some(t) = type_args.first() {
                                return Some(format!("Vec<{}>", self.fmt_type(t)));
                            }
                            if let Expr::Field(owner, _, _) = callee.as_ref() {
                                if let Expr::Field(st_id, soa, _) = owner.as_ref() {
                                    if soa == "SoA" {
                                        if let Expr::Ident(sn, _) = st_id.as_ref() {
                                            return Some(format!("{}SoA", safe_ident(sn)));
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Expr::Ident(name, _) = callee.as_ref() {
                    return self.fn_ret_types.get(&safe_ident(name)).cloned();
                }
                None
            }
            Expr::Unary("try", inner, _) => self.infer_expr_type(inner),
            Expr::Unary("!", _, _) => Some("bool".to_owned()),
            Expr::Unary("-", inner, _) | Expr::Paren(inner, _) => self.infer_expr_type(inner),
            Expr::Binary(op, lhs, rhs, _) => {
                if let Some(t) = self.lane_result(op, lhs, rhs) { return Some(t); }
                if matches!(*op, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else {
                    self.infer_expr_type(lhs).or_else(|| self.infer_expr_type(rhs))
                }
            }
            _ => None,
        }
    }

    fn render_pattern(&self, pat: &Pattern) -> String {
        match pat {
            Pattern::Wild => "_".to_owned(),
            Pattern::Ident(s) => safe_ident(s),
            Pattern::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| self.render_pattern(e)).collect();
                format!("({})", parts.join(", "))
            }
            Pattern::Variant { prefix, name, args } => {
                let head = match prefix {
                    Some(p) => format!("{}.{}", p, safe_ident(name)),
                    None => format!(".{}", safe_ident(name)),
                };
                if args.is_empty() {
                    head
                } else {
                    let parts: Vec<String> = args.iter().map(|e| self.render_pattern(e)).collect();
                    format!("{head}({})", parts.join(", "))
                }
            }
            Pattern::Lit(e) => match e {
                Expr::Int(s, _) => s.clone(),
                Expr::Char(s, _) => char_to_u8_literal(s),
                Expr::Str(s, _) => escape_slime_string(s),
                _ => "_".to_owned(),
            },
        }
    }

    // Blood 0.0.27 uses full namespace paths or unqualified references to
    // sibling declarations in the same namespace. Import only real uses so
    // sharing a namespace does not create cycles between unrelated modules.
    fn namespace_value(&mut self, expr: &Expr) -> Option<String> {
        let mut path = Vec::new();
        let mut cursor = expr;
        while let Expr::Field(base, field, _) = cursor {
            path.push(field.clone());
            cursor = base;
        }
        let Expr::Ident(root, _) = cursor else { return None };
        if self.lookup_type(&safe_ident(root)).is_some() { return None; }
        path.push(root.clone());
        path.reverse();
        let binding = self.exports.value(self.namespace, &path)?;
        let leaf = path.last()?;
        let local = path.len() == 1 || &path[..path.len()-1] == self.namespace;
        if local && self.own.contains(leaf) { return Some(safe_ident(leaf)); }
        if let Some(alias) = self.required.get(&binding.source) { return Some(alias.clone()); }
        let mut name = format!("_blood_symbol_{}", self.required.len());
        while self.own.contains(&name) || self.lookup_type(&name).is_some() {
            name.push('_');
        }
        self.index_item(binding.item, Some(&name));
        self.required.insert(binding.source.clone(), name.clone());
        Some(name)
    }

    fn render_expr(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        if expected_ty == Some("[u8]") && self.infer_expr_type(expr).as_deref() == Some("str") {
            return format!("{}.as_bytes()", self.render_expr(expr, None));
        }
        if matches!(expr, Expr::Ident(..) | Expr::Field(..)) {
            if let Some(name) = self.namespace_value(expr) { return name; }
        }
        match expr {
            Expr::Int(raw, _) => {
                let has_suf = ["u128", "i128", "u64", "i64", "u32", "i32", "u16", "i16", "u8", "i8", "usize", "isize"]
                    .iter()
                    .any(|s| raw.ends_with(s));
                if has_suf {
                    raw.clone()
                } else if let Some(t) = expected_ty.filter(|t| is_int_type_name(t)) {
                    format!("{raw}{t}")
                } else {
                    raw.clone()
                }
            }
            Expr::Float(raw, _) => raw.clone(),
            Expr::Bool(b, _) => b.to_string(),
            Expr::Str(s, _) => escape_slime_string(s),
            Expr::Char(c, _) => char_to_u8_literal(c),
            Expr::Ident(name, _) => {
                let sn = safe_ident(name);
                if let Some(target) = self.view_aliases.get(&sn) {
                    target.clone()
                } else {
                    sn
                }
            }
            Expr::DotVariant { name, args, .. } => {
                let head = format!(".{}", safe_ident(name));
                match args {
                    Some(list) => {
                        let mut out = Vec::with_capacity(list.len());
                        for a in list {
                            out.push(self.render_expr(a, None));
                        }
                        format!("{head}({})", out.join(", "))
                    }
                    None => head,
                }
            }
            Expr::Tuple(elems, _) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    out.push(self.render_expr(e, None));
                }
                format!("({})", out.join(", "))
            }
            Expr::Repeat(elem, count, _) => {
                let value = self.render_expr(elem, None);
                let size = self.render_expr(count, None);
                format!("[{value}; {size}]")
            }
            Expr::Array(elems, _) => {
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    out.push(self.render_expr(e, None));
                }
                format!("[{}]", out.join(", "))
            }
            Expr::StructLit { path, fields, .. } => {
                let sname = path.iter().map(|p| safe_ident(p)).collect::<Vec<_>>().join(".");
                let mut out = Vec::with_capacity(fields.len());
                for (fname, val) in fields {
                    let sfn = safe_ident(fname);
                    let fty = self
                        .struct_fields
                        .get(&(sname.clone(), sfn.clone()))
                        .cloned();
                    let val_ty = self.infer_expr_type(val);
                    let mut vs = self.render_expr(val, fty.as_deref());
                    if let (Some(ft), Some(vt)) = (fty.as_deref(), val_ty.as_deref()) {
                        if ft != vt && is_int_type_name(ft) && is_int_type_name(vt) {
                            vs = format!("{vs}.to_{ft}()");
                        }
                    }
                    out.push(format!("{sfn}: {vs}"));
                }
                format!("{sname} {{ {} }}", out.join(", "))
            }
            Expr::Field(base, field, _) => {
                // Map Blood `std.u64.MAX` / `std.i64.MIN` constants directly to Slime literals.
                if let Expr::Field(std_id, tname, _) = base.as_ref() {
                    if matches!(std_id.as_ref(), Expr::Ident(s, _) if s == "std") {
                        if let Some(lit) = blood_std_const(tname, field) {
                            return lit.to_owned();
                        }
                    }
                }
                let bs = self.render_expr(base, None);
                format!("{bs}.{}", safe_ident(field))
            }
            Expr::Index(base, idx, _) => {
                let bs = self.render_expr(base, None);
                if let Expr::Binary(op @ (".." | "..="), lo, hi, _) = idx.as_ref() {
                    let l = self.render_as_usize(lo);
                    let h = self.render_as_usize(hi);
                    return format!("{bs}[{l}{op}{h}]");
                }
                let i = self.render_as_usize(idx);
                format!("{bs}[{i}]")
            }
            Expr::Call {
                callee,
                type_args,
                args,
                line,
            } => self.render_call(callee, type_args, args, *line),
            Expr::Unary(op, inner, line) => match *op {
                "try" => self.render_expr(inner, None),
                "spawn" => {
                    self.em.diag(
                        "M_BLOOD_SPAWN",
                        *line,
                        "Blood `spawn` requires explicit Slime `tasks { spawn { ... } }` scope",
                    );
                    format!("spawn {{ {} }}", self.render_expr(inner, None))
                }
                "-" => format!("-{}", self.render_atom_if_bin(inner)),
                "!" => format!("!{}", self.render_atom_if_bin(inner)),
                "~" => format!("~{}", self.render_atom_if_bin(inner)),
                _ => self.render_expr(inner, None),
            },
            Expr::Binary(op, lhs, rhs, _) => self.render_binary(op, lhs, rhs, expected_ty),
            Expr::TryQ(inner, _) => format!("{}?", self.render_expr(inner, None)),
            Expr::Is(scrut, pat, _) => {
                let s = self.render_expr(scrut, None);
                let p = self.render_pattern(pat);
                format!("(match {s} {{ {p} => true, _ => false }})")
            }
            Expr::Catch(scrut, arms, _) => {
                let s = self.render_expr(scrut, None);
                let mut rendered = vec!["Ok(_ok) => _ok".to_owned()];
                for arm in arms {
                    let p = self.render_pattern(&arm.pat);
                    let b = self.render_expr(&arm.body, None);
                    rendered.push(format!("Err({p}) => {b}"));
                }
                format!("match {s} {{ {} }}", rendered.join(", "))
            }
            Expr::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                let c = self.render_expr(cond, Some("bool"));
                let t = self.render_inline_block(then_body);
                match else_body {
                    Some(el) => {
                        let e = match el.as_ref() {
                            Expr::Block(estmts, _) => self.render_inline_block(estmts),
                            other => self.render_expr(other, expected_ty),
                        };
                        format!("if {c} {{ {t} }} else {{ {e} }}")
                    }
                    None => format!("if {c} {{ {t} }}"),
                }
            }
            Expr::Match { scrutinee, arms, .. } => {
                let s = self.render_expr(scrutinee, None);
                let mut parts = Vec::with_capacity(arms.len());
                for arm in arms {
                    let p = self.render_pattern(&arm.pat);
                    let b = match &arm.body {
                        Expr::Block(bstmts, _) => format!("{{ {} }}", self.render_inline_block(bstmts)),
                        other => self.render_expr(other, expected_ty),
                    };
                    if let Some(g) = &arm.guard {
                        let gs = self.render_expr(g, Some("bool"));
                        parts.push(format!("{p} if {gs} => {b}"));
                    } else {
                        parts.push(format!("{p} => {b}"));
                    }
                }
                format!("match {s} {{ {} }}", parts.join(", "))
            }
            Expr::Paren(inner, _) => format!("({})", self.render_expr(inner, expected_ty)),
            Expr::Block(stmts, _) => format!("{{ {} }}", self.render_inline_block(stmts)),
            Expr::Closure { params, body, .. } => {
                let ps: Vec<String> = params.iter().map(|p| self.render_pattern(p)).collect();
                let bs = self.render_inline_block(body);
                format!("|{}| {{ {bs} }}", ps.join(", "))
            }
            Expr::SpecialBlock { kind, body, line } => {
                let code = match kind.as_str() {
                    "handler" | "resume" => "M_BLOOD_HANDLER",
                    "unsafe" => "M_BLOOD_UNSAFE",
                    "comptime" => "M_BLOOD_COMPTIME",
                    _ => "M_BLOOD_UNSUPPORTED",
                };
                self.em.diag(
                    code,
                    *line,
                    format!("Blood `{kind}` block requires manual translation"),
                );
                if kind == "unsafe" {
                    self.em.uses_trusted = true;
                }
                format!("{{ /* blood {kind} */ {} }}", self.render_inline_block(body))
            }
        }
    }

    fn render_atom_if_bin(&mut self, expr: &Expr) -> String {
        let s = self.render_expr(expr, None);
        if matches!(expr, Expr::Binary(..)) {
            format!("({s})")
        } else {
            s
        }
    }

    fn render_inline_block(&mut self, stmts: &[Stmt]) -> String {
        if stmts.len() == 1 {
            if let Stmt::Expr(e) = &stmts[0] {
                return self.render_expr(e, None);
            }
        }
        let mut sub = BloodCtx {
            helpers: std::mem::take(&mut self.helpers),
            exports: self.exports,
            namespace: self.namespace,
            own: self.own.clone(),
            required: self.required.clone(),
            em: PortEmitter::new(Vec::new(), 64),
            soa_structs: self.soa_structs.clone(),
            fails_fns: self.fails_fns.clone(),
            wrapping_ops: self.wrapping_ops,
            in_fails_fn: self.in_fails_fn,
            mut_locals: self.mut_locals.clone(),
            local_types: self.local_types.clone(),
            view_aliases: self.view_aliases.clone(),
            fn_ret_types: self.fn_ret_types.clone(),
            struct_fields: self.struct_fields.clone(),
            fn_param_types: self.fn_param_types.clone(),
            fn_param_muts: self.fn_param_muts.clone(),
            cur_ret_ty: self.cur_ret_ty.clone(),
            in_usize_ctx: self.in_usize_ctx,
            in_test_file: self.in_test_file,
        };
        for st in stmts {
            sub.emit_stmt(st, false);
        }
        self.helpers = sub.helpers;
        self.required = sub.required;
        self.em.diagnostics.extend(sub.em.diagnostics);
        sub.em
            .out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn render_as_usize(&mut self, expr: &Expr) -> String {
        let ty = self.infer_expr_type(expr);
        if ty.as_deref().is_some_and(|t| t != "usize" && is_int_type_name(t)) {
            let s = self.render_expr(expr, ty.as_deref());
            if matches!(expr, Expr::Binary(..)) {
                format!("({s}).to_usize()")
            } else {
                format!("{s}.to_usize()")
            }
        } else {
            self.render_expr(expr, Some("usize"))
        }
    }

    fn render_call(
        &mut self,
        callee: &Expr,
        type_args: &[TypeExpr],
        args: &[(bool, bool, Expr)],
        _line: usize,
    ) -> String {
        if let Some(call) = self.render_builtin(callee, args) { return call; }
        let resolved = self.namespace_value(callee).map(|name| Expr::Ident(name, _line));
        let callee = resolved.as_ref().unwrap_or(callee);
        // Rewrite `Vec.with_capacity<T>(n)` -> `Vec.<T>.with_capacity(n.to_usize())`.
        if let Expr::Field(owner, meth, _) = callee {
            if matches!(owner.as_ref(), Expr::Ident(n, _) if n == "Vec") && meth == "with_capacity" {
                let ta = if let Some(t) = type_args.first() {
                    format!(".<{}>", self.fmt_type(t))
                } else {
                    String::new()
                };
                let arg = args
                    .first()
                    .map(|(_, _, e)| self.render_as_usize(e))
                    .unwrap_or_default();
                return format!("Vec{ta}.with_capacity({arg})");
            }
            // Rewrite `Particle.SoA.with_capacity(n)` -> `ParticleSoA.with_capacity(n.to_usize())`.
            if let Expr::Field(st_id, soa, _) = owner.as_ref() {
                if soa == "SoA" && meth == "with_capacity" {
                    if let Expr::Ident(sn, _) = st_id.as_ref() {
                        let arg = args
                            .first()
                            .map(|(_, _, e)| self.render_as_usize(e))
                            .unwrap_or_default();
                        return format!("{}SoA.with_capacity({arg})", safe_ident(sn));
                    }
                }
            }
            // Rewrite float `.to_i32()` -> Slime `.trunc_i32()`.
            if meth == "to_i32"
                && args.is_empty()
                && matches!(self.infer_expr_type(owner).as_deref(), Some("f32" | "f64"))
            {
                return format!("{}.trunc_i32()", self.render_expr(owner, None));
            }
            // Rewrite `.truncate(n)` to pass `usize`.
            if meth == "truncate" && args.len() == 1 {
                let recv = self.render_expr(owner, None);
                let coerced = self.render_as_usize(&args[0].2);
                return format!("{recv}.truncate({coerced})");
            }
            // Rewrite `x.checked_add(v)` when inside `try` -> Slime's Option already works with match;
            // normalize `.view_of_mut()` / `.view_of()` on passed slices to receiver directly.
            if matches!(meth.as_str(), "view_of" | "view_of_mut") && args.is_empty() {
                return self.render_expr(owner, None);
            }
            // Flag `std.perf.heap_allocs()` honestly (Slime enforces `@no_alloc` statically).
            if meth == "heap_allocs" && args.is_empty() {
                self.em.diag(
                    "M_BLOOD_PERF_HOOK",
                    _line,
                    "Blood `std.perf.heap_allocs()` has no runtime equivalent; Slime enforces `@no_alloc` statically",
                );
                return "0u64".to_owned();
            }
            if meth == "len" && args.is_empty() {
                let recv = self.render_expr(owner, None);
                return if self.in_usize_ctx {
                    format!("{recv}.len()")
                } else {
                    format!("{recv}.len().to_u64()")
                };
            }
        }

        let callee_s = self.render_expr(callee, None);
        let (ptypes, pmuts) = match callee {
            Expr::Ident(n, _) => {
                let sn = safe_ident(n);
                (
                    self.fn_param_types.get(&sn).cloned().unwrap_or_default(),
                    self.fn_param_muts.get(&sn).cloned().unwrap_or_default(),
                )
            }
            _ => (Vec::new(), Vec::new()),
        };

        let mut out_args = Vec::with_capacity(args.len());
        for (idx, (is_mut, is_take, arg_expr)) in args.iter().enumerate() {
            let expected = ptypes.get(idx).map(String::as_str);
            let mut arg_s = self.render_expr(arg_expr, expected);
            let wants_mut = *is_mut || pmuts.get(idx).copied().unwrap_or(false);
            if *is_take {
                arg_s = format!("take {arg_s}");
            } else if wants_mut && !arg_s.starts_with("mut ") {
                arg_s = format!("mut {arg_s}");
            }
            out_args.push(arg_s);
        }
        let ta = if type_args.is_empty() {
            String::new()
        } else {
            let ts: Vec<String> = type_args.iter().map(|t| self.fmt_type(t)).collect();
            format!(".<{}>", ts.join(", "))
        };
        format!("{callee_s}{ta}({})", out_args.join(", "))
    }

    fn render_binary(
        &mut self,
        op: &str,
        lhs: &Expr,
        rhs: &Expr,
        expected_ty: Option<&str>,
    ) -> String {
        let lt = self.infer_expr_type(lhs);
        let rt = self.infer_expr_type(rhs);
        if let Some(s) = self.render_lanes(op, lhs, rhs, lt.as_deref(), rt.as_deref()) { return s; }
        let shared = expected_ty
            .filter(|t| is_int_type_name(t) || is_float_type_name(t))
            .or_else(|| lt.as_deref().filter(|t| is_int_type_name(t) || is_float_type_name(t)))
            .or_else(|| rt.as_deref().filter(|t| is_int_type_name(t) || is_float_type_name(t)));

        let l = self.render_expr(lhs, shared);
        let shift = matches!(op, "<<" | ">>") && self.wrapping_ops;
        let mut r = self.render_expr(rhs, if shift { Some("u32") } else { shared });
        if shift && rt.as_deref().is_some_and(|t| t != "u32" && is_int_type_name(t)) {
            r = format!("({r}).to_u32()");
        }
        let l_atom = if needs_wrap_parens(lhs) {
            format!("({l})")
        } else {
            l.clone()
        };
        if self.wrapping_ops && shared.is_some_and(is_int_type_name) {
            match op {
                "+" => return format!("{l_atom}.wrapping_add({r})"),
                "-" => return format!("{l_atom}.wrapping_sub({r})"),
                "*" => return format!("{l_atom}.wrapping_mul({r})"),
                "<<" => return format!("{l_atom}.wrapping_shl({r})"),
                ">>" => return format!("{l_atom}.wrapping_shr({r})"),
                _ => {}
            }
        }
        format!("{l} {op} {r}")
    }
}

fn needs_wrap_parens(e: &Expr) -> bool {
    matches!(e, Expr::Binary(..))
}

fn is_checked_int_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(inner, _) | Expr::Unary("try", inner, _) => is_checked_int_expr(inner),
        Expr::Call { callee, .. } => matches!(
            callee.as_ref(),
            Expr::Field(_, m, _)
                if matches!(
                    m.as_str(),
                    "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem" | "checked_neg"
                )
        ),
        _ => false,
    }
}

fn render_option_pat(pat: &str) -> String {
    if let Some(rest) = pat.strip_prefix(".Ok(") {
        format!(".Some({rest}")
    } else if pat.starts_with(".Err(") || pat == ".Err" {
        ".None".to_owned()
    } else {
        pat.to_owned()
    }
}

fn bind_match_pat_type(pat: &Pattern, scrut_ty: Option<&str>, scope: &mut BTreeMap<String, String>) {
    let Some(st) = scrut_ty else {
        return;
    };
    if let Pattern::Variant { name, args, .. } = pat {
        if matches!(name.as_str(), "Ok" | "Some") && args.len() == 1 {
            if let Pattern::Ident(var) = &args[0] {
                let inner = st
                    .strip_prefix("Result<")
                    .or_else(|| st.strip_prefix("Option<"))
                    .and_then(|s| s.strip_suffix('>'))
                    .map(|s| s.split(',').next().unwrap_or(s).trim());
                if let Some(it) = inner {
                    scope.insert(safe_ident(var), it.to_owned());
                }
            }
        }
    }
}

fn is_int_type_name(s: &str) -> bool {
    matches!(
        s,
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
    )
}

fn is_float_type_name(s: &str) -> bool {
    matches!(s, "f32" | "f64")
}

fn leaf_error_type(raw: &str) -> String {
    safe_ident(raw.rsplit('.').next().unwrap_or(raw))
}

fn blood_std_const(ty: &str, name: &str) -> Option<&'static str> {
    match (ty, name) {
        ("u64", "MAX") => Some("18446744073709551615u64"),
        ("u64", "MIN") => Some("0u64"),
        ("i64", "MAX") => Some("9223372036854775807i64"),
        ("i64", "MIN") => Some("(-9223372036854775807i64 - 1i64)"),
        ("u32", "MAX") => Some("4294967295u32"),
        ("i32", "MAX") => Some("2147483647i32"),
        ("i32", "MIN") => Some("(-2147483647i32 - 1i32)"),
        _ => None,
    }
}

fn char_to_u8_literal(raw: &str) -> String {
    let val: u8 = match raw {
        "\\n" => b'\n',
        "\\r" => b'\r',
        "\\t" => b'\t',
        "\\0" => 0,
        "\\\\" => b'\\',
        "\\'" => b'\'',
        s if s.len() == 1 => s.as_bytes()[0],
        _ => return "0u8".to_owned(),
    };
    format!("{val}u8")
}

fn collect_mut_locals(stmts: &[Stmt]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for st in stmts {
        scan_stmt_mut(st, &mut out);
    }
    out
}

fn scan_stmt_mut(stmt: &Stmt, out: &mut BTreeSet<String>) {
    match stmt {
        Stmt::Assign { target, value, .. } => {
            if let Some(root) = place_root_ident(target) {
                out.insert(safe_ident(&root));
            }
            scan_expr_mut(value, out);
        }
        Stmt::Let { init, .. } | Stmt::Return(Some(init), _) | Stmt::Fail(init, _) | Stmt::Expr(init) => {
            scan_expr_mut(init, out);
        }
        Stmt::Defer(e, _) => scan_expr_mut(e, out),
        Stmt::Assert(c, m, _) => {
            scan_expr_mut(c, out);
            if let Some(msg) = m {
                scan_expr_mut(msg, out);
            }
        }
        Stmt::For { iter, body, .. } => {
            scan_expr_mut(iter, out);
            for s in body {
                scan_stmt_mut(s, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            scan_expr_mut(cond, out);
            for s in body {
                scan_stmt_mut(s, out);
            }
        }
        Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

fn scan_expr_mut(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Field(base, meth, _) = callee.as_ref() {
                if matches!(meth.as_str(),
                    "push" | "pop" | "truncate" | "clear" | "insert" | "remove" | "view_of_mut"
                    | "next" | "push_byte" | "push_bytes" | "push_u16_le" | "push_u32_le"
                    | "push_u64_le" | "reserve" | "resize" | "set"
                ) {
                    if let Some(root) = place_root_ident(base) {
                        out.insert(safe_ident(&root));
                    }
                }
                scan_expr_mut(base, out);
            } else {
                scan_expr_mut(callee, out);
            }
            for (is_mut, _, a) in args {
                if *is_mut {
                    if let Some(root) = place_root_ident(a) {
                        out.insert(safe_ident(&root));
                    }
                }
                scan_expr_mut(a, out);
            }
        }
        Expr::If { cond, then_body, else_body, .. } => {
            scan_expr_mut(cond, out);
            for s in then_body {
                scan_stmt_mut(s, out);
            }
            if let Some(el) = else_body {
                scan_expr_mut(el, out);
            }
        }
        Expr::Match { scrutinee, arms, .. } | Expr::Catch(scrutinee, arms, _) => {
            scan_expr_mut(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_mut(g, out);
                }
                scan_expr_mut(&arm.body, out);
            }
        }
        Expr::Block(stmts, _)
        | Expr::Closure { body: stmts, .. }
        | Expr::SpecialBlock { body: stmts, .. } => {
            for s in stmts {
                scan_stmt_mut(s, out);
            }
        }
        Expr::Binary(_, l, r, _) | Expr::Index(l, r, _) | Expr::Repeat(l, r, _) => {
            scan_expr_mut(l, out);
            scan_expr_mut(r, out);
        }
        Expr::Unary(_, e, _) | Expr::TryQ(e, _) | Expr::Field(e, _, _) | Expr::Is(e, _, _) | Expr::Paren(e, _) => {
            scan_expr_mut(e, out);
        }
        Expr::Tuple(elems, _) | Expr::Array(elems, _) => {
            for e in elems {
                scan_expr_mut(e, out);
            }
        }
        Expr::DotVariant { args: Some(elems), .. } => {
            for e in elems {
                scan_expr_mut(e, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_mut(e, out);
            }
        }
        _ => {}
    }
}

fn place_root_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Field(base, _, _) | Expr::Index(base, _, _) => place_root_ident(base),
        _ => None,
    }
}
