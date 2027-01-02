//! Go-to-Slime emitter with wrapping two's-complement integers, `(T, error)` -> `Result<T, str>`,
//! `defer`, `iota` constants, `TestXxx` conversion, and honest concurrency/interface diagnostics.

mod buffers;
mod byte_strings;
mod library;
mod utf8;

use crate::common::{escape_slime_string, safe_ident, PortEmitter, SourceComment};
use crate::go::ast::{Decl, Expr, FuncDecl, GoFile, GoType, Stmt};
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

struct GoCtx {
    raw_strings: bool,
    byte_arrays: BTreeSet<String>,
    prefixes: BTreeSet<String>,
    clock: bool,
    helpers: BTreeSet<&'static str>,
    current_results: Vec<String>,
    em: PortEmitter,
    local_imports: super::FileImports,
    imported_members: BTreeSet<String>,
    standard: super::FileImports,
    uses_lowercase: bool,
    /// Local variable simplified Slime types.
    local_types: Vec<BTreeMap<String, String>>,
    /// Function return types for inference.
    fn_ret_types: BTreeMap<String, Vec<String>>,
    /// Function parameter types for literal coercion.
    fn_param_types: BTreeMap<String, Vec<String>>,
    /// Known concrete variadic functions mapping name -> `(fixed_count, elem_ty)`.
    variadic_fns: BTreeMap<String, (usize, String)>,
    /// Active function's `Result` mode (`(T, error)` -> `Result<T, str>`).
    in_result_fn: bool,
    /// Functions lowered from `(T, error)` or `error` to `Result`.
    result_fns: BTreeMap<String, (String, String)>,
    /// Active function's expected ok return type.
    cur_ret_ty: String,
    /// Ordered Go result slots, including names for a bare return.
    results: Vec<crate::go::ast::Field>,
    /// Active `iota` value while emitting a `const` declaration.
    cur_iota: i64,
    /// True when translating inside a `*_test.go` file.
    in_test_file: bool,
    /// Stack of C-style `for` post statements emitted before `continue`.
    for_posts: Vec<Option<Stmt>>,
    /// Struct fields indexed for composite literal normalization.
    struct_fields: BTreeMap<String, Vec<(String, String)>>,
    /// Generic type names declaring type parameters (omit bare annotations at use sites).
    generic_types: BTreeSet<String>,
    /// Concrete non-empty Go interfaces emitted as Slime traits (trait -> method names).
    concrete_traits: BTreeMap<String, Vec<String>>,
    /// Method return types keyed by `(receiver_type, method_name)`.
    method_ret_types: BTreeMap<(String, String), String>,
    /// Constants known to be integers (for `iota` / `const` typing).
    const_types: BTreeMap<String, String>,
    /// Active method receiver identifier mapped to Slime `self`.
    recv_alias: Option<String>,
    /// True when the active Result-converted function assigns its named `error` slot.
    err_written: bool,
    /// Counter for unique synthetic temporary names.
    tmp_id: usize,
}

/// Emits a parsed `GoFile` into a `PortModule`.
pub fn emit_file(
    file: &GoFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
) -> PortModule {
    emit_linked(file, comments, capacity_hint, path_label, is_test_file, BTreeMap::new())
}

pub(crate) fn emit_linked(
    file: &GoFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
    local_imports: super::FileImports,
) -> PortModule {
    let comments_total = comments.len();
    let mut standard: super::FileImports = local_imports.keys().map(|&line| (line, BTreeMap::new())).collect();
    standard.entry(0).or_default();
    for (alias, path, line) in &file.imports {
        if matches!(
            path.as_str(),
            "strings" | "unicode" | "unicode/utf8" | "fmt" | "time" | "math/rand" | "math" | "strconv"
        ) {
            let local = alias
                .as_deref()
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
            if let Some((_, names)) = standard.range_mut(..=*line).next_back() {
                names.insert(local.to_owned(), path.clone());
            }
        }
    }
    let raw_strings = file
        .imports
        .iter()
        .any(|(_, path, _)| path == "unicode/utf8");
    let mut ctx = GoCtx {
        raw_strings,
        byte_arrays: buffers::read_only_arrays(file),
        prefixes: BTreeSet::new(),
        clock: false,
        helpers: BTreeSet::new(),
        current_results: vec![],
        standard,
        uses_lowercase: false,
        local_imports,
        imported_members: BTreeSet::new(),
        em: PortEmitter::new(comments, capacity_hint),
        local_types: vec![BTreeMap::new()],
        fn_ret_types: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        variadic_fns: BTreeMap::new(),
        in_result_fn: false,
        result_fns: BTreeMap::new(),
        cur_ret_ty: "()".to_owned(),
        results: Vec::new(),
        cur_iota: 0,
        in_test_file: is_test_file,
        for_posts: Vec::new(),
        struct_fields: BTreeMap::new(),
        generic_types: BTreeSet::new(),
        concrete_traits: BTreeMap::new(),
        method_ret_types: BTreeMap::new(),
        const_types: BTreeMap::new(),
        recv_alias: None,
        err_written: false,
        tmp_id: 0,
    };

    for decl in &file.decls {
        match decl {
            Decl::Type(td) => {
                if !td.type_params.is_empty() {
                    ctx.generic_types.insert(safe_ident(&td.name));
                }
                if let GoType::Struct(fields) = &td.ty {
                    ctx.struct_fields.insert(
                        safe_ident(&td.name),
                        fields
                            .iter()
                            .map(|(fnm, fty)| (safe_ident(fnm), map_go_type(fty)))
                            .collect(),
                    );
                } else if let GoType::Interface(methods) = &td.ty {
                    if is_concrete_interface(methods) {
                        ctx.concrete_traits.insert(
                            safe_ident(&td.name),
                            methods.iter().map(|(m, _)| safe_ident(m)).collect(),
                        );
                    }
                }
            }
            Decl::Func(f) => {
                let fname = safe_ident(&f.name);
                let ret = byte_strings::results(f, raw_strings);
                if ret.iter().any(|t| t == "_GoString") {
                    ctx.helpers.insert("type _GoString = Vec<u8>\n");
                }
                if byte_strings::prefix_results(f, &ret) {
                    ctx.prefixes.insert(fname.clone());
                }
                if let Some(recv) = &f.receiver {
                    if let [single] = ret.as_slice() {
                        ctx.method_ret_types.insert(
                            (safe_ident(&receiver_base_name(&recv.ty)), fname.clone()),
                            single.clone(),
                        );
                    }
                }
                ctx.fn_ret_types.insert(fname.clone(), ret);
                if is_error_pair(&f.results) {
                    ctx.result_fns.insert(
                        fname.clone(),
                        (map_go_type(&f.results[0].ty), "str".to_owned()),
                    );
                }
                if let Some(last) = f.params.last() {
                    if let GoType::Variadic(inner) = &last.ty {
                        let elem_ty = map_go_type(inner);
                        if elem_ty != "Any" && !matches!(inner.as_ref(), GoType::Interface(_)) {
                            ctx.variadic_fns
                                .insert(fname.clone(), (f.params.len() - 1, elem_ty));
                        }
                    }
                }
                ctx.fn_param_types
                    .insert(fname, f.params.iter().map(|p| byte_strings::input(&p.ty, raw_strings)).collect());
            }
            Decl::Const { name, ty, value, .. } => {
                let t = ty
                    .as_ref()
                    .map(map_go_type)
                    .or_else(|| match value {
                        Expr::Float(..) => Some("f64".to_owned()),
                        Expr::Str(..) => Some("str".to_owned()),
                        _ => Some("i64".to_owned()),
                    })
                    .unwrap_or_else(|| "i64".to_owned());
                ctx.const_types.insert(safe_ident(name), t);
            }
            Decl::Var { .. } => {}
        }
    }

    if !file.package.is_empty() {
        ctx.em.flush_comments_before(1);
        ctx.em.writeln(&format!("// Go package: {}", file.package));
    }
    for (alias, path, line) in &file.imports {
        ctx.em.flush_comments_before(*line);
        if path == "unsafe" {
            ctx.em.uses_trusted = true;
            ctx.em.emit_obligation(
                "go",
                "provenance",
                *line,
                "import \"unsafe\"",
                "Audit all unsafe.Pointer conversions and layout assumptions.",
            );
        }
        let prefix = alias.as_deref().map(|a| format!("{a} ")).unwrap_or_default();
        ctx.em.writeln(&format!("// go import {prefix}\"{path}\""));
    }
    if !file.imports.is_empty() {
        ctx.em.writeln("");
    }

    // Group methods by receiver type after top-level declarations.
    let mut impl_groups: BTreeMap<String, Vec<&FuncDecl>> = BTreeMap::new();
    for decl in &file.decls {
        match decl {
            Decl::Type(td) => {
                ctx.em.flush_comments_before(td.line);
                ctx.emit_type_decl(&td.name, &td.type_params, &td.ty, td.line);
            }
            Decl::Const {
                name,
                ty,
                value,
                iota,
                line,
            } => {
                ctx.em.flush_comments_before(*line);
                if name == "_" {
                    continue;
                }
                ctx.cur_iota = *iota;
                let ts = ty
                    .as_ref()
                    .map(map_go_type)
                    .or_else(|| ctx.const_types.get(&safe_ident(name)).cloned())
                    .unwrap_or_else(|| "i64".to_owned());
                let vs = ctx.render_expr(value, Some(&ts));
                ctx.em
                    .writeln(&format!("pub const {}: {ts} = {vs}", safe_ident(name)));
            }
            Decl::Var {
                name,
                ty,
                init,
                line,
            } => {
                ctx.em.flush_comments_before(*line);
                let array = safe_ident(name);
                if ctx.byte_arrays.contains(&array) {
                    if let Some(Expr::CompositeLit { elems, .. }) = init {
                        let values = elems
                            .iter()
                            .map(|(_, e)| ctx.render_expr(e, Some("u8")))
                            .collect::<Vec<_>>();
                        ctx.em.writeln(&format!(
                            "fn _go_array_{array}() -> [u8; {}] {{ [{}] }}",
                            values.len(),
                            values.join(", ")
                        ));
                        continue;
                    }
                }
                let ts = ty
                    .as_ref()
                    .map(map_go_type)
                    .unwrap_or_else(|| "i64".to_owned());
                ctx.em
                    .diag("M_GO_VAR_GLOBAL", *line, format!("package-level Go var `{name}` requires explicit state"));
                let vs = init
                    .as_ref()
                    .map(|e| ctx.render_expr(e, Some(&ts)))
                    .unwrap_or_else(|| go_default_value(&ts));
                ctx.em
                    .writeln(&format!("pub const {}: {ts} = {vs}", safe_ident(name)));
            }
            Decl::Func(f) => {
                if let Some(recv) = &f.receiver {
                    let tname = receiver_base_name(&recv.ty);
                    impl_groups.entry(tname).or_default().push(f);
                } else {
                    ctx.em.flush_comments_before(f.line);
                    ctx.emit_func(f, false);
                }
            }
        }
    }

    let traits_snapshot: Vec<(String, Vec<String>)> = ctx
        .concrete_traits
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (tname, methods) in impl_groups {
        let stname = safe_ident(&tname);
        let mut emitted_methods = BTreeSet::new();
        for (trait_name, req) in &traits_snapshot {
            let matching: Vec<&&FuncDecl> = req
                .iter()
                .filter_map(|rm| methods.iter().find(|m| safe_ident(&m.name) == *rm))
                .collect();
            if matching.len() == req.len() {
                ctx.em.writeln(&format!("impl {trait_name} for {stname} {{"));
                ctx.em.indent += 1;
                for m in matching {
                    ctx.em.flush_comments_before(m.line);
                    emitted_methods.insert(safe_ident(&m.name));
                    ctx.emit_func(m, true);
                }
                ctx.em.indent -= 1;
                ctx.em.writeln("}");
                ctx.em.writeln("");
            }
        }
        let rest: Vec<&FuncDecl> = methods
            .into_iter()
            .filter(|m| !emitted_methods.contains(&safe_ident(&m.name)))
            .collect();
        if !rest.is_empty() {
            ctx.em.writeln(&format!("impl {stname} {{"));
            ctx.em.indent += 1;
            for m in rest {
                ctx.em.flush_comments_before(m.line);
                ctx.emit_func(m, true);
            }
            ctx.em.indent -= 1;
            ctx.em.writeln("}");
            ctx.em.writeln("");
        }
    }
    ctx.em.flush_remaining_comments();
    if ctx.uses_lowercase {
        ctx.em.out.push_str(super::strings::lowercase_helper());
    }
    for helper in ctx.helpers {
        ctx.em.out.push_str(helper);
    }
    let imports = ctx.imported_members.into_iter().collect::<String>();
    ctx.em.out.insert_str(0, &imports);

    PortModule {
        lang: SourceLang::Go,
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

fn receiver_base_name(ty: &GoType) -> String {
    match ty {
        GoType::Ptr(inner) => receiver_base_name(inner),
        GoType::Named(n) => n.clone(),
        _ => "Self".to_owned(),
    }
}

fn is_error_pair(results: &[crate::go::ast::Field]) -> bool {
    results.len() == 2 && matches!(&results[1].ty, GoType::Named(n) if n == "error")
}

fn map_go_type(ty: &GoType) -> String {
    match ty {
        GoType::Named(n) => match n.as_str() {
            "int" | "int64" => "i64".to_owned(),
            "int32" | "rune" => "i32".to_owned(),
            "int16" => "i16".to_owned(),
            "int8" => "i8".to_owned(),
            "uint" | "uint64" | "uintptr" => "u64".to_owned(),
            "uint32" => "u32".to_owned(),
            "uint16" => "u16".to_owned(),
            "uint8" | "byte" => "u8".to_owned(),
            "float32" => "f32".to_owned(),
            "float64" => "f64".to_owned(),
            "bool" => "bool".to_owned(),
            "string" => "str".to_owned(),
            "error" => "str".to_owned(),
            "any" => "Any".to_owned(),
            other => safe_ident(other.rsplit('.').next().unwrap_or(other)),
        },
        GoType::Ptr(inner) => map_go_type(inner),
        GoType::Slice(inner) | GoType::Array(_, inner) => format!("Vec<{}>", map_go_type(inner)),
        GoType::Map(k, v) => format!("Map<{}, {}>", map_go_type(k), map_go_type(v)),
        GoType::Chan(inner) => format!("Chan<{}>", map_go_type(inner)),
        GoType::Variadic(inner) => format!("Vec<{}>", map_go_type(inner)),
        GoType::Interface(_) => "Any".to_owned(),
        GoType::Struct(_) => "Struct".to_owned(),
        GoType::Func(params, results) => {
            let ps: Vec<String> = params.iter().map(map_go_type).collect();
            let ret = match results.as_slice() {
                [] => String::new(),
                [r] => format!(" -> {}", map_go_type(r)),
                rs => format!(
                    " -> ({})",
                    rs.iter().map(map_go_type).collect::<Vec<_>>().join(", ")
                ),
            };
            format!("fn({}){ret}", ps.join(", "))
        }
    }
}

// A value returned from Go can own storage created by the callee.
fn result_type(ty: &GoType) -> String {
    match ty {
        GoType::Named(n) if n == "string" => "String".to_owned(),
        _ => map_go_type(ty),
    }
}

fn is_int_type(t: &str) -> bool {
    matches!(
        t,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    )
}

impl GoCtx {
    fn emit_type_decl(&mut self, name: &str, type_params: &[String], ty: &GoType, line: usize) {
        let sname = safe_ident(name);
        let tparams = format_type_params(type_params);
        match ty {
            GoType::Struct(fields) => {
                if fields.iter().any(|(_, ty)| map_go_type(ty) == "str") {
                    self.em.writeln(&format!("pub view struct {sname}{tparams} {{"));
                } else {
                    self.em.writeln("@copy");
                    self.em.writeln(&format!("pub struct {sname}{tparams} {{"));
                }
                self.em.indent += 1;
                for (fname, fty) in fields {
                    let vis = if fname.starts_with(|c: char| c.is_ascii_uppercase()) {
                        "pub "
                    } else {
                        ""
                    };
                    self.em
                        .writeln(&format!("{vis}{}: {},", safe_ident(fname), map_go_type(fty)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            GoType::Interface(methods) => {
                let all_concrete = is_concrete_interface(methods);
                if !all_concrete {
                    self.em.diag(
                        "M_GO_INTERFACE",
                        line,
                        format!("Go interface `{name}` requires explicit Slime trait bounds"),
                    );
                }
                self.em.writeln(&format!("pub trait {sname}{tparams} {{"));
                self.em.indent += 1;
                for (mname, sig) in methods {
                    if let Some(m) = sig {
                        let ps: Vec<String> = std::iter::once("self".to_owned())
                            .chain(m.params.iter().enumerate().map(|(i, t)| format!("arg{i}: {}", map_go_type(t))))
                            .collect();
                        let ret = match m.results.as_slice() {
                            [] => String::new(),
                            [r] => format!(" -> {}", map_go_type(r)),
                            rs => format!(
                                " -> ({})",
                                rs.iter().map(map_go_type).collect::<Vec<_>>().join(", ")
                            ),
                        };
                        self.em.writeln(&format!("fn {}({}){ret}", safe_ident(mname), ps.join(", ")));
                    } else {
                        self.em.writeln(&format!("// method {}", safe_ident(mname)));
                    }
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            other => {
                self.em
                    .writeln(&format!("pub type {sname}{tparams} = {}", map_go_type(other)));
                self.em.writeln("");
            }
        }
    }

    fn emit_func(&mut self, f: &FuncDecl, in_impl: bool) {
        let fname = safe_ident(&f.name);
        let is_test = (self.in_test_file || fname.starts_with("Test"))
            && f.params.len() == 1
            && matches!(&f.params[0].ty, GoType::Ptr(inner) if matches!(inner.as_ref(), GoType::Named(n) if n == "testing.T"));
        self.em.enter_fn(fname.clone());

        let mut scope = BTreeMap::new();
        let mut params_out = Vec::new();
        let prev_recv = self.recv_alias.take();
        if let Some(recv) = &f.receiver {
            let is_ptr = matches!(recv.ty, GoType::Ptr(_));
            let self_kw = if is_ptr { "mut self" } else { "self" };
            params_out.push(self_kw.to_owned());
            if !recv.name.is_empty() {
                let rname = safe_ident(&recv.name);
                self.recv_alias = Some(rname.clone());
                scope.insert(rname, map_go_type(&recv.ty));
            }
        }
        let mut written_params = BTreeSet::new();
        let mut shadow_mut_params: Vec<(String, String)> = Vec::new();
        if let Some(body) = &f.body {
            collect_mut_targets(body, &mut written_params);
            // Only declarations at function scope can reuse a parameter.
            for stmt in body {
                if let Stmt::ShortVar(names, _, _) = stmt {
                    written_params.extend(names.iter().map(|n| safe_ident(n)));
                }
            }
        }
        let mut extra_tparams = Vec::new();
        for (pidx, p) in f.params.iter().enumerate() {
            if matches!(p.ty, GoType::Chan(_)) {
                self.em
                    .diag("M_GO_CHAN", f.line, format!("parameter `{}` uses Go channel", p.name));
            }
            if let GoType::Variadic(inner) = &p.ty {
                let elem_ty = map_go_type(inner);
                if elem_ty == "Any" || matches!(inner.as_ref(), GoType::Interface(_)) {
                    self.em
                        .diag("M_GO_VARIADIC", f.line, format!("variadic parameter `{}` mapped to Vec", p.name));
                }
            }
            if matches!(p.ty, GoType::Interface(_)) {
                self.em
                    .diag("M_GO_INTERFACE", f.line, format!("interface parameter `{}` requires trait bound", p.name));
            }
            let pname = safe_ident(&p.name);
            let ty = if matches!(&p.ty,GoType::Ptr(inner) if matches!(inner.as_ref(),GoType::Named(n) if n=="testing.B"))
            {
                self.helpers.insert(library::BENCH);
                "_GoBenchmark".into()
            } else if let GoType::Named(tn) = &p.ty {
                let stn = safe_ident(tn);
                if self.concrete_traits.contains_key(&stn) {
                    let tp = format!("_GoI{pidx}");
                    extra_tparams.push(format!("{tp}: {stn}"));
                    tp
                } else {
                    byte_strings::input(&p.ty, self.raw_strings)
                }
            } else {
                byte_strings::input(&p.ty, self.raw_strings)
            };
            let is_ref = matches!(p.ty, GoType::Ptr(_) | GoType::Slice(_) | GoType::Map(_, _));
            let kw = if is_ref && written_params.contains(&pname) {
                "mut "
            } else {
                ""
            };
            if !is_ref && written_params.contains(&pname) {
                shadow_mut_params.push((pname.clone(), ty.clone()));
            }
            scope.insert(pname.clone(), ty.clone());
            params_out.push(format!("{kw}{pname}: {ty}"));
        }

        self.current_results = byte_strings::results(f, self.raw_strings);
        let (ret_clause, in_res, ok_ty) = if is_error_pair(&f.results) {
            self.em.result_conversions += 1;
            let ok = map_go_type(&f.results[0].ty);
            (format!(" -> Result<{ok}, str>"), true, ok)
        } else if f.results.len() == 1 {
            if matches!(&f.results[0].ty, GoType::Named(n) if n == "error") {
                self.em.result_conversions += 1;
                let error = if self.raw_strings { "String" } else { "str" };
                (format!(" -> Result<(), {error}>"), true, "()".to_owned())
            } else {
                let ok = self.current_results[0].clone();
                (format!(" -> {ok}"), false, ok)
            }
        } else if f.results.len() > 1 {
            let parts = &self.current_results;
            let tup = format!("({})", parts.join(", "));
            (format!(" -> {tup}"), false, tup)
        } else {
            (String::new(), false, "()".to_owned())
        };

        let vis = if in_impl || f.name.starts_with(|c: char| c.is_ascii_uppercase()) || f.name == "main" {
            "pub "
        } else {
            ""
        };
        let mut ret_clause = ret_clause;
        if self.current_results.iter().any(|t| t == "[u8]") {
            let sources = f
                .params
                .iter()
                .filter(|p| matches!(&p.ty, GoType::Named(n) if n=="string"))
                .map(|p| safe_ident(&p.name))
                .collect::<Vec<_>>();
            if sources.len() > 1 {
                ret_clause.push_str(&format!(" from {}", sources.join(", ")));
            }
        }
        self.clock = false;
        let mut all_tparams: Vec<String> = f.type_params.iter().map(|p| safe_ident(p)).collect();
        all_tparams.extend(extra_tparams);
        let tparams = if all_tparams.is_empty() {
            String::new()
        } else {
            format!("<{}>", all_tparams.join(", "))
        };
        if is_test {
            self.em.writeln(&format!("test \"{fname}\" {{"));
        } else {
            self.em.writeln(&format!(
                "{vis}fn {fname}{tparams}({}){ret_clause} {{",
                params_out.join(", ")
            ));
        }

        let effects_pos = self
            .em
            .out
            .strip_suffix(" {\n")
            .expect("Slime function and test signatures end with an opening block")
            .len();
        self.em.indent += 1;
        let prev_res = self.in_result_fn;
        let prev_err_written = self.err_written;
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, ok_ty);
        self.in_result_fn = in_res;
        self.err_written = f.body.as_deref().is_some_and(|body| {
            f.results
                .iter()
                .find(|r| matches!(&r.ty, GoType::Named(n) if n == "error") && !r.name.is_empty())
                .is_some_and(|err_r| {
                    let mut written = BTreeSet::new();
                    collect_mut_targets(body, &mut written);
                    written.contains(&safe_ident(&err_r.name))
                })
        });
        self.results.clone_from(&f.results);
        self.local_types.push(scope);
        for (sp, st) in shadow_mut_params {
            self.em.writeln(&format!("let mut {sp}: {st} = {sp}"));
        }

        if let Some(body) = &f.body {
            // Initialize named return variables when present.
            for (i,r) in f.results.iter().enumerate() {
                if !r.name.is_empty() && !(in_res && matches!(&r.ty, GoType::Named(n) if n == "error")) {
                    let rt = if in_res { result_type(&r.ty) } else { self.current_results[i].clone() };
                    let rname = safe_ident(&r.name);
                    self.bind_local(&rname, rt.clone());
                    self.em
                        .writeln(&format!("let mut {rname}: {rt} = {}", go_default_value(&rt)));
                }
            }
            self.emit_stmts(body);
        }

        if self.clock {
            self.em.out.insert_str(effects_pos, " uses { Clock }");
            self.em.capabilities.insert("Clock".to_owned());
        }
        self.local_types.pop();
        self.in_result_fn = prev_res;
        self.err_written = prev_err_written;
        self.recv_alias = prev_recv;
        self.cur_ret_ty = prev_ret;
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        self.em.exit_fn(f.line, is_test);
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
        self.const_types.get(name).cloned()
    }

    fn emit_stmts(&mut self, stmts: &[Stmt]) {
        let mut i = 0;
        while i < stmts.len() {
            if self.in_result_fn && i + 1 < stmts.len() {
                if let Some((bind_name, call_expr, line)) =
                    match_go_err_propagate(&stmts[i], &stmts[i + 1])
                {
                    self.em.flush_comments_before(line);
                    let rhs_s = self.render_expr(call_expr, None);
                    if let Some(name) = bind_name {
                        let sn = safe_ident(name);
                        self.em.writeln(&format!("let mut {sn} = {rhs_s}?"));
                    } else {
                        self.em.writeln(&format!("{rhs_s}?"));
                    }
                    i += 2;
                    continue;
                }
            }
            self.emit_stmt(&stmts[i]);
            i += 1;
        }
    }

    fn binding_type(&self, expr: &Expr) -> Option<String> {
        self.infer_expr_type(expr).or_else(|| match expr {
            Expr::Int(..) => Some("i64".to_owned()),
            Expr::Unary("-" | "+" | "^", inner, _) => self.binding_type(inner),
            Expr::Ident(n, _) if matches!(n.as_str(), "true" | "false") => Some("bool".to_owned()),
            _ => None,
        })
    }

    // Go evaluates all right-hand sides once before writing any destination,
    // including the reused names of a mixed short declaration.
    fn emit_parallel(&mut self, names: &[String], declared: &[bool], rhs: &[Expr], line: usize, explicit: Option<&str>) {
        if rhs.len() != 1 && rhs.len() != names.len() {
            self.em.diag("M_GO_ASSIGN_ARITY", line, "parallel assignment count mismatch");
            return;
        }
        let mut temps = Vec::new();
        for i in 0..names.len() {
            let mut tmp = format!("_go_{line}_{i}");
            while names.contains(&tmp) || self.lookup_type(&tmp).is_some() || self.fn_ret_types.contains_key(&tmp) {
                tmp.push('_');
            }
            temps.push(tmp);
        }
        let mut types = Vec::new();
        if let [call] = rhs {
            if self.rebind_prefixes(names, declared, call, &temps) {
                return;
            }
            if let (Expr::Index(base, key, _), [val_name, ok_name]) = (call, names) {
                if let Some((k_ty, v_ty)) = self.infer_expr_type(base).and_then(|t| parse_map_type(&t)) {
                    let b = self.render_expr(base, None);
                    let k = self.render_expr(key, Some(&k_ty));
                    let zero = go_default_value(&v_ty);
                    self.em.writeln(&format!(
                        "let ({}, {}) = match {b}.get({k}) {{ Some(_go_mv) => (_go_mv, true), None => ({zero}, false) }}",
                        temps[0], temps[1]
                    ));
                    for (i, (nm, ty)) in [(val_name, v_ty.as_str()), (ok_name, "bool")].into_iter().enumerate() {
                        if nm == "_" {
                            continue;
                        }
                        if declared[i] {
                            self.bind_local(nm, ty.to_owned());
                            self.em.writeln(&format!("let mut {nm}: {ty} = {}", temps[i]));
                        } else {
                            self.em.writeln(&format!("{nm} = {}", temps[i]));
                        }
                    }
                    return;
                }
            }
            if let Expr::Call(callee, _, _) = call {
                if let Expr::Selector(base, meth, ln) = callee.as_ref() {
                    if self.imported(base, *ln, "math/rand") && meth == "Read" {
                        types.extend([Some("i64".into()), Some("Option<String>".into())]);
                    }
                    if self.imported(base, *ln, "unicode/utf8")
                        && matches!(
                            meth.as_str(),
                            "DecodeRune"
                                | "DecodeLastRune"
                                | "DecodeRuneInString"
                                | "DecodeLastRuneInString"
                        )
                    {
                        types.extend([Some("i32".to_owned()), Some("i64".to_owned())]);
                    }
                }
                let result_sig = match callee.as_ref() {
                    Expr::Ident(name, _) => self.result_fns.get(&safe_ident(name)).cloned(),
                    Expr::Selector(base, meth, ln)
                        if self.imported(base, *ln, "strconv") && meth == "Atoi" =>
                    {
                        Some(("i64".to_owned(), "str".to_owned()))
                    }
                    _ => None,
                };
                if let Some((ok_ty, err_ty)) = result_sig {
                    if names.len() == 2 {
                        let res_tmp = self.next_tmp("res");
                        let value = self.render_expr(call, None);
                        let zero = go_default_value(&ok_ty);
                        let (err_wrap, err_opt) = if err_ty == "str" {
                            ("Some(String.from(_go_err))", "Option<String>".to_owned())
                        } else {
                            ("Some(_go_err)", format!("Option<{err_ty}>"))
                        };
                        self.em.writeln(&format!("let {res_tmp} = {value}"));
                        self.em.writeln(&format!(
                            "let ({}, {}) = match {res_tmp} {{ Ok(_go_ok) => (_go_ok, None), Err(_go_err) => ({zero}, {err_wrap}) }}",
                            temps[0], temps[1]
                        ));
                        for (i, (nm, ty)) in [(names[0].as_str(), ok_ty.as_str()), (names[1].as_str(), err_opt.as_str())].into_iter().enumerate() {
                            if nm == "_" {
                                continue;
                            }
                            if declared[i] {
                                self.bind_local(nm, ty.to_owned());
                                self.em.writeln(&format!("let mut {nm}: {ty} = {}", temps[i]));
                            } else {
                                self.em.writeln(&format!("{nm} = {}", temps[i]));
                            }
                        }
                        return;
                    }
                }
                if let Expr::Ident(name, _) = callee.as_ref() {
                    let key = safe_ident(name);
                    if let Some(results) = self.fn_ret_types.get(&key) {
                        if results.len() == names.len() {
                            types.extend(results.iter().cloned().map(Some));
                        }
                    }
                }
            }
            if types.is_empty() {
                self.em.diag("M_GO_MULTI_RESULT", line, "unresolved multi-result call requires checking the return types");
            }
            let value = self.render_expr(call, None);
            self.em.writeln(&format!("let ({}) = {value}", temps.join(", ")));
        } else {
            for (i, expr) in rhs.iter().enumerate() {
                let ty = if let Some(t) = explicit {
                    Some(t.to_owned())
                } else if declared[i] {
                    self.binding_type(expr)
                } else {
                    self.lookup_type(&names[i])
                };
                let value = self.render_expr(expr, ty.as_deref());
                self.em.writeln(&format!("let {} = {value}", temps[i]));
                types.push(ty);
            }
        }
        for (i, name) in names.iter().enumerate() {
            if name == "_" {
                continue;
            }
            if declared[i] {
                if let Some(ty) = explicit
                    .or_else(|| types.get(i).and_then(Option::as_deref))
                    .filter(|t| !self.generic_types.contains(*t))
                {
                    self.bind_local(name, ty.to_owned());
                    self.em.writeln(&format!("let mut {name}: {ty} = {}", temps[i]));
                } else {
                    if let Some(ty) = explicit.or_else(|| types.get(i).and_then(Option::as_deref)) {
                        self.bind_local(name, ty.to_owned());
                    }
                    self.em.writeln(&format!("let mut {name} = {}", temps[i]));
                }
            } else {
                self.em.writeln(&format!("{name} = {}", temps[i]));
            }
        }
    }

    fn emit_subtest(&mut self, receiver: &Expr, args: &[Expr], line: usize) -> bool {
        let [name, Expr::FuncLit { params, results, body, .. }] = args else { return false };
        let [param] = params.as_slice() else { return false };
        let GoType::Ptr(inner) = &param.ty else { return false };
        if !matches!(inner.as_ref(), GoType::Named(n) if n == "testing.T")
            || !results.is_empty() || self.infer_expr_type(receiver).as_deref() != Some("T") {
            return false;
        }
        // Keep the callback boundary: an early return ends this row, not
        // the parent test. Evaluate its label even if no failure is reported.
        let label = self.render_expr(name, Some("str"));
        self.em.writeln("{");
        self.em.indent += 1;
        self.em.writeln(&format!("let _ = {label}"));
        self.em.writeln(&format!("let _go_run_{line} = || {{"));
        self.em.indent += 1;
        self.local_types.push(BTreeMap::new());
        self.bind_local(&safe_ident(&param.name), "T".into());
        self.emit_stmts(body);
        self.local_types.pop();
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln(&format!("_go_run_{line}()"));
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }

    fn emit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::ShortVar(names, rhs, line) => {
                self.em.flush_comments_before(*line);
                if names.len() == 1 && rhs.len() == 1 {
                    if self.local_test_helper(&names[0], &rhs[0]) {
                        return;
                    }
                    let sname = safe_ident(&names[0]);
                    let ty = self.binding_type(&rhs[0]);
                    let val = self.render_expr(&rhs[0], ty.as_deref());
                    if let Some(t) = ty {
                        self.bind_local(&sname, t.clone());
                        if self.generic_types.contains(&t) {
                            self.em.writeln(&format!("let mut {sname} = {val}"));
                        } else {
                            self.em.writeln(&format!("let mut {sname}: {t} = {val}"));
                        }
                    } else {
                        self.em.writeln(&format!("let mut {sname} = {val}"));
                    }
                } else {
                    let names = names.iter().map(|n| safe_ident(n)).collect::<Vec<_>>();
                    let declared = names
                        .iter()
                        .map(|n| !self.local_types.last().is_some_and(|s| s.contains_key(n)))
                        .collect::<Vec<_>>();
                    self.emit_parallel(&names, &declared, rhs, *line, None);
                }
            }
            Stmt::Var(specs) => {
                for spec in specs {
                    self.em.flush_comments_before(spec.line);
                    let ty = spec.ty.as_ref().map(|t| {
                        if self.raw_strings {
                            result_type(t)
                        } else {
                            map_go_type(t)
                        }
                    });
                    let names = spec.names.iter().map(|n| safe_ident(n)).collect::<Vec<_>>();
                    if names.len() > 1 && !spec.values.is_empty() {
                        self.emit_parallel(&names, &vec![true; names.len()], &spec.values, spec.line, ty.as_deref());
                        continue;
                    }
                    for name in names {
                        let init = spec.values.first();
                        let ty = ty.clone().or_else(|| init.and_then(|expr| self.binding_type(expr)));
                        let value = match init {
                            Some(expr) => self.render_expr(expr, ty.as_deref()),
                            None => go_default_value(ty.as_deref().expect("var without initializer has a type")),
                        };
                        if name == "_" {
                            self.em.writeln(&format!("let _ = {value}"));
                        } else if let Some(t) = ty {
                            if self.generic_types.contains(&t) {
                                self.em.writeln(&format!("let mut {name} = {value}"));
                            } else {
                                self.em.writeln(&format!("let mut {name}: {t} = {value}"));
                            }
                            self.bind_local(&name, t);
                        } else {
                            self.em.writeln(&format!("let mut {name} = {value}"));
                        }
                    }
                }
            }
            Stmt::Assign { lhs, op, rhs, line } => {
                self.em.flush_comments_before(*line);
                if lhs.len() == 1 && rhs.len() == 1 {
                    if *op == "=" && self.append_bytes(&lhs[0], &rhs[0], *line) {
                        return;
                    }
                    if *op == "=" {
                        if let Expr::Index(base, key, _) = &lhs[0] {
                            if let Some((k_ty, v_ty)) = self.infer_expr_type(base).and_then(|t| parse_map_type(&t)) {
                                let b = self.render_expr(base, None);
                                let k = self.render_expr(key, Some(&k_ty));
                                let v = self.render_expr(&rhs[0], Some(&v_ty));
                                self.em.writeln(&format!("{b}.insert({k}, {v})"));
                                return;
                            }
                        }
                        if let Expr::Call(callee, args, _) = &rhs[0] {
                            if matches!(callee.as_ref(), Expr::Ident(n, _) if n == "append") && args.len() >= 2 {
                                let lhs_s = self.render_expr(&lhs[0], None);
                                let dst_s = self.render_expr(&args[0], None);
                                if lhs_s == dst_s {
                                    let elem_ty = self
                                        .infer_expr_type(&lhs[0])
                                        .and_then(|t| t.strip_prefix("Vec<")?.strip_suffix('>').map(str::to_owned));
                                    for item in &args[1..] {
                                        if let Expr::Unary("...", spread, _) = item {
                                            let sp = self.render_expr(spread, None);
                                            let id = self.next_tmp("e");
                                            self.em.writeln(&format!("for {id} in {sp} {{ {lhs_s}.push({id}) }}"));
                                        } else {
                                            let v = self.render_expr(item, elem_ty.as_deref());
                                            self.em.writeln(&format!("{lhs_s}.push({v})"));
                                        }
                                    }
                                    return;
                                }
                            }
                        }
                    }
                    let lt = self.infer_expr_type(&lhs[0]);
                    let ls = self.render_expr(&lhs[0], None);
                    let r_exp = if matches!(*op, "<<=" | ">>=") {
                        Some("u32")
                    } else {
                        lt.as_deref()
                    };
                    let rs = self.render_expr(&rhs[0], r_exp);
                    if lt.as_deref().is_some_and(is_int_type) {
                        match *op {
                            "+=" => {
                                self.em.writeln(&format!("{ls} = {ls}.wrapping_add({rs})"));
                                return;
                            }
                            "-=" => {
                                self.em.writeln(&format!("{ls} = {ls}.wrapping_sub({rs})"));
                                return;
                            }
                            "*=" => {
                                self.em.writeln(&format!("{ls} = {ls}.wrapping_mul({rs})"));
                                return;
                            }
                            "<<=" => {
                                self.em.writeln(&format!("{ls} = {ls}.wrapping_shl({rs})"));
                                return;
                            }
                            ">>=" => {
                                self.em.writeln(&format!("{ls} = {ls}.wrapping_shr({rs})"));
                                return;
                            }
                            "&^=" => {
                                self.em.writeln(&format!("{ls} = {ls} & ~({rs})"));
                                return;
                            }
                            _ => {}
                        }
                    }
                    self.em.writeln(&format!("{ls} {op} {rs}"));
                } else {
                    let all_safe_places = lhs.iter().all(|e| matches!(e, Expr::Ident(..) | Expr::Index(..)));
                    if !all_safe_places {
                        self.em.diag("M_GO_ASSIGN_PLACE", *line, "parallel assignment requires stabilizing indexed or indirect destinations");
                    }
                    let mut names = Vec::with_capacity(lhs.len());
                    let mut map_place = false;
                    for e in lhs {
                        if let Expr::Index(base, idx, _) = e {
                            if self.infer_expr_type(base).as_deref().is_some_and(|t| parse_map_type(t).is_some()) {
                                map_place = true;
                            }
                            let bs = self.render_expr(base, None);
                            let it = self.index_bound(idx);
                            let itmp = self.next_tmp("idx");
                            self.em.writeln(&format!("let {itmp} = {it}"));
                            names.push(format!("{bs}[{itmp}]"));
                        } else {
                            names.push(self.render_expr(e, None));
                        }
                    }
                    if map_place && all_safe_places {
                        self.em.diag("M_GO_ASSIGN_PLACE", *line, "parallel assignment into Go map requires `.insert` lowering");
                    }
                    self.emit_parallel(&names, &vec![false; names.len()], rhs, *line, None);
                }
            }
            Stmt::IncDec(expr, is_inc, line) => {
                self.em.flush_comments_before(*line);
                let ty = self.infer_expr_type(expr).unwrap_or_else(|| "i64".to_owned());
                let s = self.render_expr(expr, None);
                let method = if *is_inc { "wrapping_add" } else { "wrapping_sub" };
                let one = if is_int_type(&ty) { format!("1{ty}") } else { "1i64".to_owned() };
                self.em.writeln(&format!("{s} = {s}.{method}({one})"));
            }
            Stmt::If {
                init,
                cond,
                then_body,
                else_body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let has_init = init.is_some();
                if let Some(i_stmt) = init {
                    self.em.writeln("{");
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    self.emit_stmt(i_stmt);
                }
                let c = self.render_expr(cond, Some("bool"));
                self.em.writeln(&format!("if {c} {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.emit_stmts(then_body);
                self.local_types.pop();
                self.em.indent -= 1;
                if !else_body.is_empty() {
                    self.em.writeln("} else {");
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    self.emit_stmts(else_body);
                    self.local_types.pop();
                    self.em.indent -= 1;
                }
                self.em.writeln("}");
                if has_init {
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("}");
                }
            }
            Stmt::For {
                init,
                cond,
                post,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let has_init = init.is_some();
                if let Some(i_stmt) = init {
                    self.em.writeln("{");
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    self.emit_stmt(i_stmt);
                }
                let c = cond
                    .as_ref()
                    .map(|e| self.render_expr(e, Some("bool")))
                    .unwrap_or_else(|| "true".to_owned());
                self.em.writeln(&format!("while {c} {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.for_posts.push(post.as_deref().cloned());
                self.emit_stmts(body);
                self.for_posts.pop();
                if let Some(p) = post {
                    self.emit_stmt(p);
                }
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
                if has_init {
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("}");
                }
            }
            Stmt::ForRange {
                key,
                val,
                expr,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let k = key.as_deref().filter(|name| *name != "_").map(safe_ident);
                let v = val.as_deref().filter(|name| *name != "_").map(safe_ident);
                let es = self.render_expr(expr, None);
                let ty = self.infer_expr_type(expr);
                if ty.as_deref().is_some_and(is_int_type) || matches!(expr, Expr::Int(..)) {
                    let int_ty = ty.unwrap_or_else(|| "i64".to_owned());
                    let range_hi = self.render_expr(expr, Some(&int_ty));
                    let index = k.unwrap_or_else(|| format!("_go_index_{line}"));
                    self.local_types.push(BTreeMap::new());
                    self.em.writeln(&format!("for {index} in 0{int_ty}..{range_hi} {{"));
                    self.em.indent += 1;
                    self.bind_local(&index, int_ty);
                    self.for_posts.push(None);
                    self.emit_stmts(body);
                    self.for_posts.pop();
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    return;
                }
                let elem = ty.as_deref().and_then(|t| t.strip_prefix("Vec<")?.strip_suffix('>'));
                if let Some((k_ty, v_ty)) = ty.as_deref().and_then(parse_map_type) {
                    let key_var = k.unwrap_or_else(|| "_".to_owned());
                    let val_var = v.unwrap_or_else(|| "_".to_owned());
                    self.local_types.push(BTreeMap::new());
                    self.em.writeln(&format!("for {key_var}, {val_var} in {es} {{"));
                    self.em.indent += 1;
                    if key_var != "_" {
                        self.bind_local(&key_var, k_ty);
                    }
                    if val_var != "_" {
                        self.bind_local(&val_var, v_ty);
                    }
                    self.for_posts.push(None);
                    self.emit_stmts(body);
                    self.for_posts.pop();
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    return;
                }
                self.local_types.push(BTreeMap::new());
                if let (None, Some(value), Some(item)) = (&k, &v, elem) {
                    self.em.writeln(&format!("for {value} in {es} {{"));
                    self.em.indent += 1;
                    self.bind_local(value, item.to_owned());
                } else {
                    let index = k.unwrap_or_else(|| format!("_go_index_{line}"));
                    self.em.writeln(&format!("for {index} in 0usize..{es}.len() {{"));
                    self.em.indent += 1;
                    self.bind_local(&index, "usize".to_owned());
                    if let Some(value) = v {
                        let access = format!("{es}[{index}]");
                        if let Some((name, fields)) = elem
                            .and_then(|name| {
                                self.struct_fields.get(name).map(|fields| (name, fields))
                            })
                            .filter(|(_, f)| f.iter().any(|(_, ty)| ty == "str"))
                        {
                            let init = fields
                                .iter()
                                .map(|(k, _)| format!("{k}: {access}.{k}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.em
                                .writeln(&format!("let {value} = {name} {{ {init} }}"));
                        } else {
                            self.em.writeln(&format!("let {value} = {access}"));
                        }
                        if let Some(item) = elem { self.bind_local(&value, item.to_owned()); }
                    }
                }
                self.for_posts.push(None);
                self.emit_stmts(body);
                self.for_posts.pop();
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Switch {
                tag,
                is_type_switch,
                cases,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if *is_type_switch {
                    self.em
                        .diag("M_GO_TYPE_SWITCH", *line, "Go type switch requires Slime enum match");
                }
                if let Some(t) = tag {
                    let ts = self.render_expr(t, None);
                    self.em.writeln(&format!("match {ts} {{"));
                    self.em.indent += 1;
                    let mut has_default = false;
                    for (ci, case) in cases.iter().enumerate() {
                        let pat = if case.exprs.is_empty() {
                            has_default = true;
                            "_".to_owned()
                        } else {
                            case.exprs
                                .iter()
                                .map(|e| self.render_expr(e, None))
                                .collect::<Vec<_>>()
                                .join(" | ")
                        };
                        self.em.writeln(&format!("{pat} => {{"));
                        self.em.indent += 1;
                        let mut idx = ci;
                        loop {
                            let mut fell = false;
                            for cs in &cases[idx].body {
                                if matches!(cs, Stmt::Fallthrough(_)) {
                                    fell = true;
                                    continue;
                                }
                                self.emit_stmt(cs);
                            }
                            if !fell || idx + 1 >= cases.len() {
                                if fell {
                                    self.em.diag("M_GO_FALLTHROUGH", *line, "Go `fallthrough` at last case requires manual review");
                                }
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
                } else {
                    // Tagless switch -> chained `if / else if / else`.
                    for (idx, case) in cases.iter().enumerate() {
                        if case.exprs.is_empty() {
                            if idx > 0 {
                                self.em.writeln("} else {");
                            } else {
                                self.em.writeln("{");
                            }
                        } else {
                            let cond = case
                                .exprs
                                .iter()
                                .map(|e| self.render_expr(e, Some("bool")))
                                .collect::<Vec<_>>()
                                .join(" || ");
                            if idx == 0 {
                                self.em.writeln(&format!("if {cond} {{"));
                            } else {
                                self.em.writeln(&format!("}} else if {cond} {{"));
                            }
                        }
                        self.em.indent += 1;
                        for cs in &case.body {
                            self.emit_stmt(cs);
                        }
                        self.em.indent -= 1;
                    }
                    if !cases.is_empty() {
                        self.em.writeln("}");
                    }
                }
            }
            Stmt::Return(exprs, line) => {
                self.em.flush_comments_before(*line);
                if self.in_result_fn && exprs.len() == 2 {
                    let ok_val = self.render_expr(&exprs[0], Some(&self.cur_ret_ty.clone()));
                    if matches!(&exprs[1], Expr::Ident(n, _) if n == "nil") {
                        self.em.writeln(&format!("return Ok({ok_val})"));
                    } else {
                        let err_val = self.render_expr(&exprs[1], Some("str"));
                        self.em.writeln(&format!("return Err({err_val})"));
                    }
                } else if self.in_result_fn && exprs.len() == 1 {
                    if matches!(&exprs[0], Expr::Ident(n, _) if n == "nil") {
                        self.em.writeln("return Ok(())");
                    } else {
                        let err_val = self.render_expr(
                            &exprs[0],
                            Some(if self.raw_strings { "String" } else { "str" }),
                        );
                        self.em.writeln(&format!("return Err({err_val})"));
                    }
                } else if exprs.is_empty() {
                    if self.results.is_empty() {
                        self.em.writeln("return");
                    } else if self.results.iter().any(|r| r.name.is_empty() || r.name == "_")
                        || (self.in_result_fn && self.err_written)
                    {
                        self.em.diag("M_GO_NAMED_RESULT", *line, "bare return requires explicit error or blank result handling");
                        self.em.writeln("return");
                    } else if self.in_result_fn {
                        let val_names: Vec<String> = self
                            .results
                            .iter()
                            .filter(|r| !matches!(&r.ty, GoType::Named(n) if n == "error"))
                            .map(|r| safe_ident(&r.name))
                            .collect();
                        match val_names.as_slice() {
                            [] => self.em.writeln("return Ok(())"),
                            [one] => self.em.writeln(&format!("return Ok({one})")),
                            many => self.em.writeln(&format!("return Ok(({}))", many.join(", "))),
                        }
                    } else {
                        let names = self.results.iter().map(|r| safe_ident(&r.name)).collect::<Vec<_>>();
                        if names.len() == 1 {
                            self.em.writeln(&format!("return {}", names[0]));
                        } else {
                            self.em.writeln(&format!("return ({})", names.join(", ")));
                        }
                    }
                } else if exprs.len() == 1 {
                    let exp = self.cur_ret_ty.clone();
                    let s = self.render_expr(&exprs[0], Some(&exp));
                    self.em.writeln(&format!("return {s}"));
                } else {
                    let parts: Vec<String> = exprs
                        .iter()
                        .enumerate()
                        .map(|(i, e)| {
                            let ty = self.current_results.get(i).cloned();
                            self.render_expr(e, ty.as_deref())
                        })
                        .collect();
                    self.em.writeln(&format!("return ({})", parts.join(", ")));
                }
            }
            Stmt::Defer(expr, line) => {
                self.em.flush_comments_before(*line);
                if let Expr::Call(callee, args, _) = expr {
                    if let Expr::FuncLit { params, body, .. } = callee.as_ref() {
                        if params.is_empty() && args.is_empty() {
                            self.em.writeln("defer {");
                            self.em.indent += 1;
                            self.local_types.push(BTreeMap::new());
                            self.emit_stmts(body);
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("}");
                            return;
                        }
                    }
                    // Go evaluates deferred call arguments eagerly at the `defer` statement.
                    let mut arg_exprs = Vec::with_capacity(args.len());
                    let mut temp_bindings = Vec::new();
                    for a in args {
                        let tmp = self.next_tmp("da");
                        let ty = self.infer_expr_type(a);
                        let val = self.render_expr(a, None);
                        self.em.writeln(&format!("let {tmp} = {val}"));
                        if let Some(t) = ty {
                            temp_bindings.push((tmp.clone(), t));
                        }
                        arg_exprs.push(Expr::Ident(tmp, *line));
                    }
                    self.local_types.push(temp_bindings.into_iter().collect());
                    let lowered = self.render_call(callee, &arg_exprs, *line);
                    self.local_types.pop();
                    self.em.writeln(&format!("defer {{ {lowered} }}"));
                    return;
                }
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("defer {{ {s} }}"));
            }
            Stmt::Go(expr, line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_GO_GOROUTINE", *line, "goroutine requires structured Slime `tasks { spawn { ... } }`");
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("/* go {s} */"));
            }
            Stmt::Select(line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_GO_SELECT", *line, "Go `select` requires explicit channel wait handling");
                self.em.writeln("/* select { ... } */");
            }
            Stmt::Break(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("break");
            }
            Stmt::Continue(line) => {
                self.em.flush_comments_before(*line);
                if let Some(Some(post)) = self.for_posts.last().cloned() {
                    self.emit_stmt(&post);
                }
                self.em.writeln("continue");
            }
            Stmt::Fallthrough(line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_GO_FALLTHROUGH", *line, "Go `fallthrough` requires manual control-flow review");
            }
            Stmt::Goto(lbl, line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_GO_GOTO", *line, format!("Go `goto {lbl}` has no Slime equivalent"));
            }
            Stmt::Expr(expr, line) => {
                self.em.flush_comments_before(*line);
                // Lower Go testing.T assertions (`t.Fatal`, `t.Fatalf`, `t.Error`, `t.Errorf`).
                if let Expr::Call(callee, args, _) = expr {
                    if let Expr::Selector(receiver, meth, _) = callee.as_ref() {
                        if meth == "Helper"
                            && args.is_empty()
                            && self.infer_expr_type(receiver).as_deref() == Some("T")
                        {
                            return;
                        }
                        if meth == "Run" && self.emit_subtest(receiver, args, *line) {
                            return;
                        }
                        if matches!(meth.as_str(), "Fatal" | "Fatalf" | "Error" | "Errorf") {
                            let msg = args
                                .first()
                                .map(|a| self.render_expr(a, Some("str")))
                                .unwrap_or_else(|| "\"test failed\"".to_owned());
                            let msg = match args.first().and_then(|e| self.infer_expr_type(e)).as_deref() {
                                Some("Option<String>") => format!("{msg}.unwrap().as_str()"),
                                Some("Result<(), String>") => format!("(match {msg} {{ Err(e) => e, Ok(_) => String.new() }}).as_str()"),
                                _ => msg
                            };
                            self.em.writeln(&format!("assert false, {msg}"));
                            return;
                        }
                    }
                }
                let s = self.render_expr(expr, None);
                self.em.writeln(&s);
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
        }
    }

    fn imported(&self, receiver: &Expr, line: usize, package: &str) -> bool {
        let Expr::Ident(name, _) = receiver else { return false };
        self.lookup_type(&safe_ident(name)).is_none() &&
            self.standard.range(..=line).next_back()
                .and_then(|(_, names)| names.get(name)).is_some_and(|path| path == package)
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Ident(n, _) => {
                if n == "iota" {
                    return Some("i64".to_owned());
                }
                self.lookup_type(&safe_ident(n))
            }
            Expr::Float(..) => Some("f64".to_owned()),
            Expr::Str(..) => Some("str".to_owned()),
            Expr::Rune(..) => Some("i32".to_owned()),
            Expr::Index(base, _, _) => {
                let base = self.infer_expr_type(base)?;
                if let Some((_, v_ty)) = parse_map_type(&base) {
                    return Some(v_ty);
                }
                match base.as_str() {
                    "str" | "String" | "[u8]" | "_GoString" => Some("u8".into()),
                    other => Some(other.strip_prefix("Vec<")?.strip_suffix('>')?.to_owned()),
                }
            }
            Expr::Slice(base, _, _, cap_eq_hi, _) => self.infer_expr_type(base).map(|ty| {
                if *cap_eq_hi && ty.starts_with("Vec<") {
                    return ty;
                }
                match ty.as_str() {
                    "Vec<u8>" | "_GoString" => "[u8]".to_owned(),
                    "String" => "str".to_owned(),
                    other => other
                        .strip_prefix("Vec<")
                        .and_then(|s| s.strip_suffix('>'))
                        .map(|inner| format!("[{inner}]"))
                        .unwrap_or_else(|| other.to_owned()),
                }
            }),
            Expr::Selector(base, field, line) => {
                if self.imported(base, *line, "unicode/utf8")
                    && matches!(field.as_str(), "RuneError" | "MaxRune")
                {
                    return Some("i32".into());
                }
                let ty = self.infer_expr_type(base)?;
                self.struct_fields.get(&ty)?.iter()
                    .find(|(name, _)| name == &safe_ident(field)).map(|(_, t)| t.clone())
            }
            Expr::Call(callee, args, _) => {
                if let Some(t) = self.library_type(callee, args) {
                    return Some(t);
                }
                if matches!(callee.as_ref(), Expr::Selector(base, name, line)
                    if name == "EncodeRune" && self.imported(base, *line, "unicode/utf8"))
                {
                    return Some("i64".into());
                }
                if matches!(callee.as_ref(), Expr::Selector(base, name, line)
                    if name == "ToLower" && self.imported(base, *line, "strings")) {
                    return Some("String".to_owned());
                }
                if let Expr::Ident(n, _) = callee.as_ref() {
                    if let Some(t) = go_conv_target(n) {
                        return Some(t.to_owned());
                    }
                    if matches!(n.as_str(), "len" | "cap" | "copy") {
                        return Some("i64".to_owned());
                    }
                    if matches!(n.as_str(), "min" | "max") {
                        return args.first().and_then(|a| self.infer_expr_type(a));
                    }
                    if n == "make" {
                        if let Some(Expr::TypeArg(ty, _)) = args.first() {
                            return Some(map_go_type(ty));
                        }
                    }
                    if let Some([single]) = self.fn_ret_types.get(&safe_ident(n)).map(Vec::as_slice) {
                        return Some(single.clone());
                    }
                }
                if let Expr::Selector(base, meth, _) = callee.as_ref() {
                    if let Some(bty) = self.infer_expr_type(base) {
                        if let Some(rt) = self.method_ret_types.get(&(bty, safe_ident(meth))) {
                            return Some(rt.clone());
                        }
                    }
                }
                None
            }
            Expr::CompositeLit { ty, .. } => Some(map_go_type(ty)),
            Expr::Binary(op, l, r, _) => {
                if *op == "+"
                    && matches!(self.infer_expr_type(l).as_deref(), Some("str" | "String"))
                    && !matches!((l.as_ref(), r.as_ref()), (Expr::Str(..), Expr::Str(..)))
                {
                    return Some("String".into());
                }
                if matches!(*op, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else {
                    self.infer_expr_type(l).or_else(|| self.infer_expr_type(r))
                }
            }
            Expr::Unary("!", _, _) => Some("bool".to_owned()),
            Expr::Unary("-" | "^", inner, _) => self.infer_expr_type(inner),
            _ => None,
        }
    }

    fn render_expr(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        if expected_ty == Some("_GoString") {
            self.helpers.insert("type _GoString = Vec<u8>\n");
            self.helpers.insert(buffers::COPY);
            return format!("_go_copy_bytes({})", self.arg_bytes(expr));
        }
        if expected_ty == Some("[u8]") {
            return self.arg_bytes(expr);
        }
        if matches!(expected_ty, Some("str" | "String")) {
            match (expected_ty, self.infer_expr_type(expr).as_deref()) {
                (Some("String"), Some("str")) => return format!("String.from({})", self.render_expr(expr, None)),
                (Some("str"), Some("String")) => return format!("({}).as_str()", self.render_expr(expr, None)),
                _ => {}
            }
        }
        match expr {
            Expr::Int(raw, _) => {
                let clean = raw.replace('_', "");
                if let Some(et) = expected_ty.filter(|t| is_int_type(t)) {
                    format!("{clean}{et}")
                } else if let Some(et @ ("f32" | "f64")) = expected_ty {
                    // Go's untyped integer literals can inhabit a floating parameter
                    // or be compared to a floating result without an explicit cast.
                    let (digits, base) = match clean.as_bytes() {
                        [b'0', b'x' | b'X', ..] => (&clean[2..], 16),
                        [b'0', b'b' | b'B', ..] => (&clean[2..], 2),
                        [b'0', b'o' | b'O', ..] => (&clean[2..], 8),
                        [b'0', _, ..] => (&clean[1..], 8),
                        _ => return format!("{clean}.0{et}"),
                    };
                    match u128::from_str_radix(digits, base) {
                        Ok(value) => format!("{value}.0{et}"),
                        Err(_) => clean,
                    }
                } else {
                    clean
                }
            }
            Expr::Float(raw, _) => raw.replace('_', ""),
            Expr::Str(s, _) => escape_slime_string(s),
            Expr::Rune(r, _) => {
                let ty = expected_ty.filter(|t| is_int_type(t)).unwrap_or("i32");
                format!("{}{ty}", rune_codepoint(r))
            }
            Expr::Ident(n, _) => match n.as_str() {
                "iota" => {
                    let suf = expected_ty.filter(|t| is_int_type(t)).unwrap_or("i64");
                    format!("{}{suf}", self.cur_iota)
                }
                "true" | "false" => n.clone(),
                "nil" => "None".to_owned(),
                other
                    if self.byte_arrays.contains(&safe_ident(other))
                        && self.lookup_type(&safe_ident(other)).is_none() =>
                {
                    // Only copy into append is proven non-escaping. Slices
                    // assigned to variables may alias writable global state.
                    self.em.diag(
                        "M_GO_VAR_GLOBAL",
                        expr.line(),
                        format!("package array `{other}` may alias mutable state"),
                    );
                    safe_ident(other)
                }
                other => {
                    let s = safe_ident(other);
                    if self.recv_alias.as_deref() == Some(s.as_str()) {
                        "self".to_owned()
                    } else {
                        s
                    }
                }
            },
            Expr::Selector(base, sel, line) => {
                if self.imported(base, *line, "time") && sel == "Second" {
                    return "1000000000u64".into();
                }
                if self.imported(base, *line, "unicode/utf8") {
                    match sel.as_str() {
                        "RuneError" => return "65533i32".into(),
                        "MaxRune" => return "1114111i32".into(),
                        _ => {}
                    }
                }
                if self.imported(base, *line, "unicode") && sel == "MaxASCII" {
                    return format!("127{}", expected_ty.filter(|t| is_int_type(t)).unwrap_or("i32"));
                }
                if let (Expr::Ident(pkg, _), Some((file, imports))) =
                    (base.as_ref(), self.local_imports.range(..=*line).next_back())
                {
                    if let Some(module) = imports.get(pkg).filter(|_| self.lookup_type(&safe_ident(pkg)).is_none()) {
                        let name = safe_ident(sel);
                        let local = format!("_pkg_{file}_{}_{name}", safe_ident(pkg));
                        self.imported_members.insert(format!("use {module}.{name} as {local}\n"));
                        return local;
                    }
                }
                format!("{}.{}", self.render_expr(base, None), safe_ident(sel))
            }
            Expr::Index(base, idx, _) => {
                let bty = self.infer_expr_type(base);
                if let Some((k_ty, v_ty)) = bty.as_deref().and_then(parse_map_type) {
                    let b = self.render_expr(base, None);
                    let k = self.render_expr(idx, Some(&k_ty));
                    let zero = go_default_value(&v_ty);
                    return format!("match {b}.get({k}) {{ Some(_go_mv) => _go_mv, None => {zero} }}");
                }
                let mut b = self.render_expr(base, None);
                if matches!(bty.as_deref(), Some("str" | "String")) {
                    b.push_str(".as_bytes()");
                }
                let i = match self.infer_expr_type(idx) {
                    Some(ty) if is_int_type(&ty) && ty != "usize" => format!("({}).to_usize()", self.render_expr(idx, Some(&ty))),
                    _ => self.render_expr(idx, Some("usize")),
                };
                format!("{b}[{i}]")
            }
            Expr::Slice(base, lo, hi, cap_eq_hi, _) => {
                let bty = self.infer_expr_type(base);
                let mut b = self.render_expr(base, None);
                if bty
                    .as_deref()
                    .is_some_and(|t| t == "_GoString" || t.starts_with("Vec<"))
                {
                    b.push_str(".as_slice()");
                }
                let l = lo
                    .as_ref()
                    .map(|e| self.index_bound(e))
                    .unwrap_or_else(|| "0usize".to_owned());
                let h = hi
                    .as_ref()
                    .map(|e| self.index_bound(e))
                    .unwrap_or_else(|| format!("{b}.len()"));
                let view = format!("{b}[{l}..{h}]");
                if *cap_eq_hi && bty.as_deref().is_some_and(|t| t.starts_with("Vec<")) {
                    let vt = self.next_tmp("sc");
                    let it = self.next_tmp("sx");
                    let ty = bty.unwrap_or_default();
                    format!("{{ let mut {vt}: {ty} = Vec.new(); for {it} in {view} {{ {vt}.push({it}) }}; {vt} }}")
                } else {
                    view
                }
            }
            Expr::Call(callee, args, line) => self.render_call(callee, args, *line),
            Expr::CompositeLit { ty, elems, line } => {
                let ts = match ty {
                    GoType::Named(n) if n.is_empty() => expected_ty.unwrap_or("unknown").to_owned(),
                    _ => map_go_type(ty),
                };
                if let GoType::Map(k_ty, v_ty) = ty {
                    let ks = map_go_type(k_ty);
                    let vs = map_go_type(v_ty);
                    let mut out = format!("{{ let mut _go_map_{line}: Map<{ks}, {vs}> = Map.new()\n");
                    for (key, expr) in elems {
                        let Some(key_expr) = key else {
                            continue;
                        };
                        let k_val = self.render_expr(key_expr, Some(&ks));
                        let v_val = self.render_expr(expr, Some(&vs));
                        out.push_str(&format!("_go_map_{line}.insert({k_val}, {v_val})\n"));
                    }
                    out.push_str(&format!("_go_map_{line} }}"));
                    return out;
                }
                if let GoType::Slice(inner) | GoType::Array(_, inner) = ty {
                    if let GoType::Array(len, _) = ty {
                        if len != "..." && len.parse::<usize>().ok() != Some(elems.len()) {
                            self.em.diag("M_GO_ARRAY_LENGTH", *line, "fixed array length requires explicit zero initialization");
                        }
                    }
                    let inner = map_go_type(inner);
                    let mut out = format!("{{ let mut _go_values_{line}: Vec<{inner}> = Vec.new()\n");
                    for (key, expr) in elems {
                        if key.is_some() {
                            self.em.diag("M_GO_KEYED_ARRAY", *line, "explicit array indexes require sparse initialization");
                        }
                        let value = self.render_expr(expr, Some(&inner));
                        out.push_str(&format!("_go_values_{line}.push({value})\n"));
                    }
                    out.push_str(&format!("_go_values_{line} }}"));
                    out
                } else {
                    let fields = self.struct_fields.get(&ts).cloned().unwrap_or_default();
                    let mut parts = Vec::new();
                    let mut filled = BTreeSet::new();
                    for (i, (key, value)) in elems.iter().enumerate() {
                        let field = if let Some(Expr::Ident(name, _)) = key {
                            let field = safe_ident(name);
                            let ty = fields.iter().find(|(n, _)| *n == field).map(|(_, ty)| ty.as_str());
                            Some((field, ty))
                        } else {
                            fields.get(i).map(|(n, ty)| (n.clone(), Some(ty.as_str())))
                        };
                        if let Some((field, ty)) = field {
                            parts.push(format!("{field}: {}", self.render_expr(value, ty)));
                            filled.insert(field);
                        } else {
                            parts.push(self.render_expr(value, None));
                        }
                    }
                    for (field, ty) in fields {
                        if !filled.contains(&field) {
                            parts.push(format!("{field}: {}", go_default_value(&ty)));
                        }
                    }
                    format!("{ts} {{ {} }}", parts.join(", "))
                }
            }
            Expr::FuncLit {
                params,
                results,
                body,
                line,
            } => {
                let mut closure_scope = BTreeMap::new();
                let mut param_names = BTreeSet::new();
                let mut ps = Vec::with_capacity(params.len());
                let mut has_unsupported_sig = results.len() > 1;
                for p in params {
                    if matches!(p.ty, GoType::Chan(_) | GoType::Interface(_) | GoType::Variadic(_)) {
                        has_unsupported_sig = true;
                    }
                    let pname = safe_ident(&p.name);
                    let ty = map_go_type(&p.ty);
                    closure_scope.insert(pname.clone(), ty.clone());
                    param_names.insert(pname.clone());
                    ps.push(format!("{pname}: {ty}"));
                }
                let mut lex_scopes = vec![param_names];
                let mutates_capture = writes_outer_capture(body, &mut lex_scopes);
                let ret_ty = match results.as_slice() {
                    [] => "()".to_owned(),
                    [r] if matches!(&r.ty, GoType::Named(n) if n == "error") => {
                        has_unsupported_sig = true;
                        "()".to_owned()
                    }
                    [r] => map_go_type(&r.ty),
                    _ => "()".to_owned(),
                };
                let mut sub_scopes = self.local_types.clone();
                sub_scopes.push(closure_scope);
                let mut sub = GoCtx {
                    raw_strings: self.raw_strings,
                    byte_arrays: self.byte_arrays.clone(),
                    prefixes: self.prefixes.clone(),
                    clock: false,
                    helpers: BTreeSet::new(),
                    current_results: results.iter().map(|r| map_go_type(&r.ty)).collect(),
                    em: PortEmitter::new(Vec::new(), 64),
                    local_imports: self.local_imports.clone(),
                    standard: self.standard.clone(),
                    uses_lowercase: false,
                    imported_members: BTreeSet::new(),
                    local_types: sub_scopes,
                    fn_ret_types: self.fn_ret_types.clone(),
                    fn_param_types: self.fn_param_types.clone(),
                    variadic_fns: self.variadic_fns.clone(),
                    in_result_fn: false,
                    result_fns: self.result_fns.clone(),
                    cur_ret_ty: ret_ty.clone(),
                    results: results.clone(),
                    cur_iota: 0,
                    in_test_file: self.in_test_file,
                    for_posts: Vec::new(),
                    struct_fields: self.struct_fields.clone(),
                    generic_types: self.generic_types.clone(),
                    concrete_traits: self.concrete_traits.clone(),
                    method_ret_types: self.method_ret_types.clone(),
                    const_types: self.const_types.clone(),
                    recv_alias: self.recv_alias.clone(),
                    err_written: false,
                    tmp_id: self.tmp_id,
                };
                for s in body {
                    sub.emit_stmt(s);
                }
                self.tmp_id = sub.tmp_id;
                self.uses_lowercase |= sub.uses_lowercase;
                self.clock |= sub.clock;
                self.helpers.extend(sub.helpers);
                self.imported_members.extend(sub.imported_members);
                self.em.uses_trusted |= sub.em.uses_trusted;
                self.em.capabilities.extend(sub.em.capabilities);
                let had_inner_diag = !sub.em.diagnostics.is_empty();
                for d in sub.em.diagnostics {
                    self.em.diag(&d.code, d.line, d.message);
                }
                self.em.obligations.extend(sub.em.obligations);
                if has_unsupported_sig || mutates_capture || had_inner_diag {
                    self.em
                        .diag("M_GO_CLOSURE", *line, "verify Go closure captures and return type");
                }
                let lines: Vec<&str> = sub
                    .em
                    .out
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect();
                let mut bs = String::new();
                for (i, part) in lines.iter().enumerate() {
                    if i > 0 {
                        let prev = lines[i - 1];
                        if prev.ends_with('{') || part.starts_with('}') {
                            bs.push(' ');
                        } else {
                            bs.push_str("; ");
                        }
                    }
                    bs.push_str(part);
                }
                let ret_clause = if ret_ty == "()" {
                    String::new()
                } else {
                    format!(" -> {ret_ty}")
                };
                if ps.is_empty() {
                    format!("||{ret_clause} {{ {bs} }}")
                } else {
                    format!("|{}|{ret_clause} {{ {bs} }}", ps.join(", "))
                }
            }
            Expr::Unary(op, inner, line) => match *op {
                "^" => format!("~({})", self.render_expr(inner, expected_ty)),
                "-" if matches!(inner.as_ref(), Expr::Binary(..)) => {
                    format!("-({})", self.render_expr(inner, expected_ty))
                }
                "-" => format!("-{}", self.render_expr(inner, expected_ty)),
                "+" => self.render_expr(inner, expected_ty),
                "!" if matches!(inner.as_ref(), Expr::Binary(..)) => {
                    format!("!({})", self.render_expr(inner, Some("bool")))
                }
                "!" => format!("!{}", self.render_expr(inner, Some("bool"))),
                "<-" => {
                    self.em
                        .diag("M_GO_CHAN", *line, "channel receive requires Slime Chan.recv");
                    format!("{}.recv()", self.render_expr(inner, None))
                }
                "&" => self.render_expr(inner, expected_ty),
                "*" => {
                    self.em
                        .diag("M_GO_DEREF", *line, "pointer dereference requires value/mut review");
                    self.render_expr(inner, expected_ty)
                }
                _ => self.render_expr(inner, expected_ty),
            },
            Expr::Binary(op, lhs, rhs, _) => self.render_binary(op, lhs, rhs, expected_ty),
            Expr::TypeAssert(inner, ty_name, line) => {
                self.em
                    .diag("M_GO_TYPE_ASSERT", *line, format!("Go type assertion `.({ty_name})` requires enum match"));
                self.render_expr(inner, None)
            }
            Expr::TypeArg(ty, _) => map_go_type(ty),
        }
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
        let (lt, rt) = if matches!(lhs, Expr::Rune(..)) && rt.is_some() { (None, rt) } else { (lt, rt) };
            if matches!(op, "==" | "!=") && matches!(rhs, Expr::Ident(n,_) if n=="nil") {
            let predicate = match lt.as_deref() {
                Some("Result<(), String>") => Some(if op == "!=" { "is_err" } else { "is_ok" }),
                Some(t) if t.starts_with("Option<") => Some(if op == "!=" { "is_some" } else { "is_none" }),
                _ => None,
            };
            if let Some(p) = predicate {
                return format!("{}.{p}()", self.render_expr(lhs, None));
            }
        }
        if op == "+"
            && matches!(lt.as_deref(), Some("String" | "str"))
            && matches!(rt.as_deref(), Some("String" | "str"))
        {
            if let (Expr::Str(a, _), Expr::Str(b, _)) = (lhs, rhs) {
                return escape_slime_string(&format!("{a}{b}"));
            }
            let l = self.render_expr(lhs, Some("str"));
            let r = self.render_expr(rhs, Some("str"));
            return format!("{{ let mut out = String.from({l}); out.push_str({r}); out }}");
        }
        if matches!(op, "==" | "!=")
            && (matches!(lt.as_deref(), Some("[u8]" | "_GoString"))
                || matches!(rt.as_deref(), Some("[u8]" | "_GoString")))
        {
            self.helpers.insert(byte_strings::EQUAL);
            let neg = if op == "!=" { "!" } else { "" };
            return format!(
                "{neg}_go_equal({}, {})",
                self.arg_bytes(lhs),
                self.arg_bytes(rhs)
            );
        }
        if matches!(op, "==" | "!=") && (lt.as_deref() == Some("String") || rt.as_deref() == Some("String")) {
            let l = self.render_expr(lhs, Some("str"));
            let r = self.render_expr(rhs, Some("str"));
            return format!("{l} {op} {r}");
        }
        let shared = expected_ty
            .filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64"))
            .or_else(|| lt.as_deref().filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64")))
            .or_else(|| rt.as_deref().filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64")));
        let l = self.render_expr(lhs, shared);
        let r = self.render_expr(rhs, if matches!(op, "<<" | ">>") { Some("u32") } else { shared });
        let l_atom = if matches!(lhs, Expr::Binary(..)) {
            format!("({l})")
        } else {
            l
        };
        if shared.is_some_and(is_int_type) {
            match op {
                "+" => return format!("{l_atom}.wrapping_add({r})"),
                "-" => return format!("{l_atom}.wrapping_sub({r})"),
                "*" => return format!("{l_atom}.wrapping_mul({r})"),
                "<<" => return format!("{l_atom}.wrapping_shl({r})"),
                ">>" => return format!("{l_atom}.wrapping_shr({r})"),
                "&^" => return format!("{l_atom} & ~({r})"),
                _ => {}
            }
        }
        let r_atom = if matches!(rhs, Expr::Binary(..)) {
            format!("({r})")
        } else {
            r
        };
        format!("{l_atom} {op} {r_atom}")
    }

    fn render_call(&mut self, callee: &Expr, args: &[Expr], line: usize) -> String {
        if let Expr::FuncLit { params, .. } = callee {
            let ptypes: Vec<String> = params.iter().map(|p| map_go_type(&p.ty)).collect();
            let c = self.render_expr(callee, None);
            let rendered: Vec<String> = args
                .iter()
                .enumerate()
                .map(|(i, a)| self.render_expr(a, ptypes.get(i).map(String::as_str)))
                .collect();
            let tmp = format!("_go_fn_{line}");
            return format!("{{ let {tmp} = {c}\n{tmp}({}) }}", rendered.join(", "));
        }
        if let Some(out) = self.library_call(callee, args) {
            return out;
        }
        if let Expr::Ident(name, _) = callee {
            if let Some(target) = go_conv_target(name) {
                if args.len() == 1 {
                    let arg_ty = self.infer_expr_type(&args[0]);
                    let s = self.render_expr(&args[0], None);
                    if matches!(arg_ty.as_deref(), Some("f32" | "f64")) {
                        return match target {
                            "i32" => format!("({s}).trunc_i32()"),
                            "i64" => format!("({s}).trunc_i64()"),
                            "u64" => format!("({s}).to_u64()"),
                            _ => format!("({s}).trunc_i64().wrapping_to_{target}()"),
                        };
                    }
                    return format!("({s}).wrapping_to_{target}()");
                }
            }
            match name.as_str() {
                "len" if args.len() == 1 => {
                    return format!("{}.len().to_i64()", self.render_expr(&args[0], None));
                }
                "append" if args.len() >= 2 => {
                    let elem_ty = self
                        .infer_expr_type(&args[0])
                        .and_then(|t| t.strip_prefix("Vec<")?.strip_suffix('>').map(str::to_owned));
                    let tmp = self.next_tmp("app");
                    let dst = self.render_expr(&args[0], None);
                    let mut out = format!("{{ let mut {tmp} = {dst}\n");
                    for item in &args[1..] {
                        if let Expr::Unary("...", spread, _) = item {
                            let sp = self.render_expr(spread, None);
                            let eid = self.next_tmp("e");
                            out.push_str(&format!("for {eid} in {sp} {{ {tmp}.push({eid}) }}\n"));
                        } else {
                            let val = self.render_expr(item, elem_ty.as_deref());
                            out.push_str(&format!("{tmp}.push({val})\n"));
                        }
                    }
                    out.push_str(&format!("{tmp} }}"));
                    return out;
                }
                "copy" if args.len() == 2 => {
                    let dst = self.render_expr(&args[0], None);
                    let src = self.render_expr(&args[1], None);
                    let ntmp = self.next_tmp("n");
                    let itmp = self.next_tmp("i");
                    return format!(
                        "{{ let {ntmp} = if {dst}.len() < {src}.len() {{ {dst}.len() }} else {{ {src}.len() }}; for {itmp} in 0usize..{ntmp} {{ {dst}[{itmp}] = {src}[{itmp}] }}; {ntmp}.to_i64() }}"
                    );
                }
                "delete" if args.len() == 2 => {
                    let m = self.render_expr(&args[0], None);
                    let k_ty = self.infer_expr_type(&args[0]).and_then(|t| parse_map_type(&t).map(|(k, _)| k));
                    let k = self.render_expr(&args[1], k_ty.as_deref());
                    return format!("let _ = {m}.remove({k})");
                }
                "clear" if args.len() == 1 => {
                    let target = self.render_expr(&args[0], None);
                    return format!("{target}.clear()");
                }
                "min" | "max" if args.len() >= 2 => {
                    let op = if name == "min" { "<" } else { ">" };
                    let elem_ty = self.infer_expr_type(&args[0]);
                    let acc = self.next_tmp("mm");
                    let mut out = format!("{{ let mut {acc} = {}; ", self.render_expr(&args[0], elem_ty.as_deref()));
                    for a in &args[1..] {
                        let vt = self.next_tmp("mv");
                        out.push_str(&format!(
                            "let {vt} = {}; if {vt} {op} {acc} {{ {acc} = {vt} }}; ",
                            self.render_expr(a, elem_ty.as_deref())
                        ));
                    }
                    out.push_str(&format!("{acc} }}"));
                    return out;
                }
                "make" => {
                    if let Some(v) = self.make_bytes(args) {
                        return v;
                    }
                    if let Some(Expr::TypeArg(ty, _)) = args.first() {
                        match ty {
                            GoType::Map(k, v) => {
                                return format!("Map.<{}, {}>.new()", map_go_type(k), map_go_type(v));
                            }
                            GoType::Slice(inner) => {
                                let it = map_go_type(inner);
                                if let Some(len_e) = args.get(1) {
                                    let len_s = self.index_bound(len_e);
                                    let tmp = self.next_tmp("mk");
                                    let idx = self.next_tmp("mi");
                                    let zero = go_default_value(&it);
                                    return format!(
                                        "{{ let mut {tmp}: Vec<{it}> = Vec.with_capacity({len_s}); for {idx} in 0usize..{len_s} {{ {tmp}.push({zero}) }}; {tmp} }}"
                                    );
                                }
                                return format!("Vec.<{it}>.new()");
                            }
                            _ => {}
                        }
                    }
                    return "Vec.new()".to_owned();
                }
                "panic" => {
                    let msg = args
                        .first()
                        .map(|a| self.render_expr(a, Some("str")))
                        .unwrap_or_else(|| "\"panic\"".to_owned());
                    return format!("assert false, {msg}");
                }
                "println" | "print" => {
                    if args.len() == 1 {
                        return format!("println({})", self.render_expr(&args[0], None));
                    }
                    let mut out = "{ ".to_owned();
                    let mut tmps = Vec::with_capacity(args.len());
                    for a in args {
                        let tmp = self.next_tmp("p");
                        let ty = self.infer_expr_type(a);
                        let v = self.render_expr(a, None);
                        let borrow = if ty.as_deref() == Some("String") && matches!(a, Expr::Ident(..)) {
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
                _ => {}
            }
            let local = self.lookup_type(&safe_ident(name));
            let helper = local
                .as_deref()
                .and_then(|s| s.strip_prefix("_GoTestHelper:"));
            let skip_test = usize::from(helper.is_some());
            let callee_key = helper
                .map(str::to_owned)
                .unwrap_or_else(|| safe_ident(name));
            let ptypes = self
                .fn_param_types
                .get(&callee_key)
                .cloned()
                .unwrap_or_default();
            if let Some((fixed, elem_ty)) = self.variadic_fns.get(&callee_key).cloned() {
                if args.len() >= fixed + skip_test {
                    let mut rendered: Vec<String> = args
                        .iter()
                        .skip(skip_test)
                        .take(fixed)
                        .enumerate()
                        .map(|(i, a)| self.render_expr(a, ptypes.get(i).map(String::as_str)))
                        .collect();
                    let trailing = &args[skip_test + fixed..];
                    let packed = match trailing {
                        [] => format!("Vec.<{elem_ty}>.new()"),
                        [Expr::Unary("...", inner, _)] => self.render_expr(inner, None),
                        items if items.iter().any(|e| matches!(e, Expr::Unary("...", ..))) => {
                            self.em.diag("M_GO_VARIADIC", line, format!("mixed spread call to `{callee_key}` requires manual review"));
                            let vals: Vec<String> = items.iter().map(|a| self.render_expr(a, Some(&elem_ty))).collect();
                            vals.join(", ")
                        }
                        items => {
                            let mut out = format!("{{ let mut _go_v_{line}: Vec<{elem_ty}> = Vec.new()\n");
                            for a in items {
                                let v = self.render_expr(a, Some(&elem_ty));
                                out.push_str(&format!("_go_v_{line}.push({v})\n"));
                            }
                            out.push_str(&format!("_go_v_{line} }}"));
                            out
                        }
                    };
                    rendered.push(packed);
                    return format!("{}({})", safe_ident(name), rendered.join(", "));
                }
            }
            let rendered: Vec<String> = args
                .iter()
                .enumerate()
                .skip(skip_test)
                .map(|(i, a)| {
                    let exp = ptypes.get(i).map(String::as_str);
                    let mut val = self.render_expr(a, exp);
                    if let Some(et) = exp {
                        let aty = self.infer_expr_type(a);
                        if et.starts_with("Vec<")
                            && (aty.as_deref().is_some_and(|t| t.starts_with('[') && t.ends_with(']'))
                                || matches!(a, Expr::Slice(..)))
                        {
                            let vt = self.next_tmp("cv");
                            let it = self.next_tmp("cx");
                            val = format!("{{ let mut {vt}: {et} = Vec.new(); for {it} in {val} {{ {vt}.push({it}) }}; {vt} }}");
                        }
                    }
                    val
                })
                .collect();
            return format!("{}({})", safe_ident(name), rendered.join(", "));
        }
        if let Expr::Selector(base, meth, sel_line) = callee {
            if self.imported(base, *sel_line, "unicode/utf8")
                && meth == "EncodeRune"
                && args.len() == 2
            {
                self.helpers.insert(utf8::ENCODE);
                return format!(
                    "_go_encode(mut {}.as_mut_slice(), {})",
                    self.render_expr(&args[0], None),
                    self.render_expr(&args[1], Some("i32"))
                );
            }
            if self.imported(base, *sel_line, "unicode/utf8") && args.len() == 1 {
                let decode = match meth.as_str() {
                    "DecodeRune" | "DecodeRuneInString" => Some("_go_first"),
                    "DecodeLastRune" | "DecodeLastRuneInString" => Some("_go_last"),
                    _ => None,
                };
                if let Some(decode) = decode {
                    self.helpers.insert(utf8::DECODE);
                    return format!("{decode}({})", self.arg_bytes(&args[0]));
                }
            }
            if self.imported(base, *sel_line, "strings") && meth == "ToLower" && args.len() == 1 {
                self.uses_lowercase = true;
                return format!("_go_lowercase({})", self.render_expr(&args[0], Some("str")));
            }
            if matches!(base.as_ref(), Expr::Ident(p, _) if p == "fmt") && meth == "Println" {
                if args.len() == 1 {
                    return format!("println({})", self.render_expr(&args[0], None));
                }
                let mut out = "{ ".to_owned();
                let mut tmps = Vec::with_capacity(args.len());
                for a in args {
                    let tmp = self.next_tmp("p");
                    let ty = self.infer_expr_type(a);
                    let v = self.render_expr(a, None);
                    let borrow = if ty.as_deref() == Some("String") && matches!(a, Expr::Ident(..)) {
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
            if matches!(base.as_ref(), Expr::Ident(p, _) if p == "errors") && meth == "New" {
                return args
                    .first()
                    .map(|a| self.render_expr(a, Some("str")))
                    .unwrap_or_else(|| "\"error\"".to_owned());
            }
            if matches!(base.as_ref(), Expr::Ident(p, _) if p == "unsafe") {
                self.em.diag("M_GO_UNSAFE", line, format!("unsafe.{meth} requires trusted audit"));
                self.em.emit_obligation(
                    "go",
                    "provenance",
                    line,
                    &format!("unsafe.{meth}"),
                    "Audit unsafe pointer operation and memory safety.",
                );
            }
        }
        let c = self.render_expr(callee, None);
        let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
        format!("{c}({})", rendered.join(", "))
    }
}

fn go_conv_target(name: &str) -> Option<&'static str> {
    match name {
        "int" | "int64" => Some("i64"),
        "int32" | "rune" => Some("i32"),
        "int16" => Some("i16"),
        "int8" => Some("i8"),
        "uint" | "uint64" | "uintptr" => Some("u64"),
        "uint32" => Some("u32"),
        "uint16" => Some("u16"),
        "uint8" | "byte" => Some("u8"),
        _ => None,
    }
}

fn match_go_err_propagate<'a>(s0: &'a Stmt, s1: &'a Stmt) -> Option<(Option<&'a str>, &'a Expr, usize)> {
    let (names, rhs, line) = match s0 {
        Stmt::ShortVar(names, rhs, line) => (names, rhs, *line),
        _ => return None,
    };
    if rhs.len() != 1 {
        return None;
    }
    let (bind, err_name) = match names.as_slice() {
        [v, e] if e != "_" => (Some(v.as_str()), e.as_str()),
        [e] if e != "_" => (None, e.as_str()),
        _ => return None,
    };
    let Stmt::If {
        init: None,
        cond,
        then_body,
        else_body,
        ..
    } = s1
    else {
        return None;
    };
    if !else_body.is_empty() || then_body.len() != 1 {
        return None;
    }
    let is_err_ne_nil = matches!(
        cond,
        Expr::Binary("!=", l, r, _)
            if matches!(l.as_ref(), Expr::Ident(n, _) if n == err_name)
                && matches!(r.as_ref(), Expr::Ident(n, _) if n == "nil")
    );
    if !is_err_ne_nil {
        return None;
    }
    let Stmt::Return(ret_exprs, _) = &then_body[0] else {
        return None;
    };
    let returns_err = matches!(
        ret_exprs.last(),
        Some(Expr::Ident(n, _)) if n == err_name
    );
    let prefix_all_zero = ret_exprs
        .split_last()
        .is_some_and(|(_, prefix)| prefix.iter().all(is_go_zero_expr));
    (returns_err && prefix_all_zero).then_some((bind, &rhs[0], line))
}

fn is_go_zero_expr(e: &Expr) -> bool {
    match e {
        Expr::Int(s, _) => matches!(s.as_str(), "0" | "0x0" | "0X0" | "0o0" | "0b0"),
        Expr::Float(s, _) => matches!(s.as_str(), "0" | "0.0" | "0."),
        Expr::Str(s, _) => s.is_empty(),
        Expr::Ident(s, _) => matches!(s.as_str(), "nil" | "false"),
        _ => false,
    }
}

fn go_default_value(ty: &str) -> String {
    match ty {
        "bool" => "false".to_owned(),
        "f32" => "0.0f32".to_owned(),
        "f64" => "0.0f64".to_owned(),
        "str" => "\"\"".to_owned(),
        "String" => "String.new()".to_owned(),
        "_GoString" => "Vec.<u8>.new()".to_owned(),
        t if is_int_type(t) => format!("0{t}"),
        t if t.starts_with("Vec<") => "Vec.new()".to_owned(),
        t if t.starts_with("Map<") => "Map.new()".to_owned(),
        _ => "0".to_owned(),
    }
}

fn rune_codepoint(raw: &str) -> u32 {
    match raw {
        "\\n" => b'\n' as u32,
        "\\r" => b'\r' as u32,
        "\\t" => b'\t' as u32,
        "\\\\" => b'\\' as u32,
        "\\'" => b'\'' as u32,
        s => s.chars().next().map(|c| c as u32).unwrap_or(0),
    }
}

fn is_concrete_interface(methods: &[(String, Option<crate::go::ast::InterfaceMethod>)]) -> bool {
    !methods.is_empty()
        && methods.iter().all(|(_, sig)| {
            sig.as_ref().is_some_and(|m| {
                m.results.len() <= 1
                    && m.params.iter().chain(m.results.iter()).all(|t| {
                        let mapped = map_go_type(t);
                        mapped != "Any" && !matches!(t, GoType::Chan(_))
                    })
            })
        })
}

fn format_type_params(params: &[String]) -> String {
    if params.is_empty() {
        String::new()
    } else {
        format!("<{}>", params.iter().map(|p| safe_ident(p)).collect::<Vec<_>>().join(", "))
    }
}

fn parse_map_type(ty: &str) -> Option<(String, String)> {
    let inner = ty.strip_prefix("Map<")?.strip_suffix('>')?;
    let (k, v) = inner.split_once(',')?;
    Some((k.trim().to_owned(), v.trim().to_owned()))
}

impl GoCtx {
    fn next_tmp(&mut self, tag: &str) -> String {
        let id = self.tmp_id;
        self.tmp_id += 1;
        format!("_go_{tag}_{id}")
    }
}

fn collect_mut_targets(stmts: &[Stmt], out: &mut BTreeSet<String>) {
    for st in stmts {
        match st {
            Stmt::Assign { lhs, .. } => {
                for e in lhs {
                    if let Some(root) = go_root_ident(e) {
                        out.insert(safe_ident(&root));
                    }
                }
            }
            Stmt::IncDec(e, _, _) => {
                if let Some(root) = go_root_ident(e) {
                    out.insert(safe_ident(&root));
                }
            }
            Stmt::Expr(Expr::Call(callee, args, _), _)
                if matches!(callee.as_ref(), Expr::Ident(n, _) if matches!(n.as_str(), "delete" | "clear" | "copy")) =>
            {
                if let Some(root) = args.first().and_then(go_root_ident) {
                    out.insert(safe_ident(&root));
                }
            }
            Stmt::Defer(Expr::Call(callee, _, _), _) => {
                if let Expr::FuncLit { body, .. } = callee.as_ref() {
                    collect_mut_targets(body, out);
                }
            }
            Stmt::If { then_body, else_body, .. } => {
                collect_mut_targets(then_body, out);
                collect_mut_targets(else_body, out);
            }
            Stmt::For { body, .. } | Stmt::ForRange { body, .. } | Stmt::Block(body, _) => {
                collect_mut_targets(body, out);
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_mut_targets(&c.body, out);
                }
            }
            _ => {}
        }
    }
}

fn writes_outer_capture(stmts: &[Stmt], scopes: &mut Vec<BTreeSet<String>>) -> bool {
    let is_local = |scopes: &[BTreeSet<String>], name: &str| {
        scopes.iter().any(|scope| scope.contains(name))
    };
    for st in stmts {
        match st {
            Stmt::ShortVar(names, _, _) => {
                if let Some(cur) = scopes.last_mut() {
                    cur.extend(names.iter().map(|n| safe_ident(n)));
                }
            }
            Stmt::Var(specs) => {
                if let Some(cur) = scopes.last_mut() {
                    for spec in specs {
                        cur.extend(spec.names.iter().map(|n| safe_ident(n)));
                    }
                }
            }
            Stmt::Assign { lhs, .. } => {
                for e in lhs {
                    if let Some(root) = go_root_ident(e) {
                        if !is_local(scopes, &safe_ident(&root)) {
                            return true;
                        }
                    }
                }
            }
            Stmt::IncDec(e, _, _) => {
                if let Some(root) = go_root_ident(e) {
                    if !is_local(scopes, &safe_ident(&root)) {
                        return true;
                    }
                }
            }
            Stmt::If { init, then_body, else_body, .. } => {
                scopes.push(BTreeSet::new());
                let mut hit = false;
                if let Some(i) = init {
                    hit |= writes_outer_capture(std::slice::from_ref(i.as_ref()), scopes);
                }
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(then_body, scopes);
                scopes.pop();
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(else_body, scopes);
                scopes.pop();
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::For { init, post, body, .. } => {
                scopes.push(BTreeSet::new());
                let mut hit = false;
                if let Some(i) = init {
                    hit |= writes_outer_capture(std::slice::from_ref(i.as_ref()), scopes);
                }
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(body, scopes);
                if let Some(p) = post {
                    hit |= writes_outer_capture(std::slice::from_ref(p.as_ref()), scopes);
                }
                scopes.pop();
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::ForRange { key, val, body, .. } => {
                let mut loop_scope = BTreeSet::new();
                if let Some(k) = key {
                    loop_scope.insert(safe_ident(k));
                }
                if let Some(v) = val {
                    loop_scope.insert(safe_ident(v));
                }
                scopes.push(loop_scope);
                let hit = writes_outer_capture(body, scopes);
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::Block(body, _) => {
                scopes.push(BTreeSet::new());
                let hit = writes_outer_capture(body, scopes);
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    scopes.push(BTreeSet::new());
                    let hit = writes_outer_capture(&c.body, scopes);
                    scopes.pop();
                    if hit {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn go_root_ident(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Index(b, _, _) | Expr::Selector(b, _, _) => go_root_ident(b),
        _ => None,
    }
}
