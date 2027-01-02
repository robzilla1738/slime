//! Go-to-Slime emitter with wrapping two's-complement integers, `(T, error)` -> `Result<T, str>`,
//! `defer`, `iota` constants, `TestXxx` conversion, and honest concurrency/interface diagnostics.

mod buffers;
mod byte_strings;
mod go_any;
mod library;
mod loop_cb;
mod utf8;

use crate::common::{escape_slime_string, safe_ident, PortEmitter, SourceComment};
use crate::go::ast::{Decl, Expr, FuncDecl, GoFile, GoType, Stmt};
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

/// Exported signatures of one Go package shared across sibling packages in the same repo.
#[derive(Clone, Debug, Default)]
pub(crate) struct PkgSigs {
    fn_ret_types: BTreeMap<String, Vec<String>>,
    result_fns: BTreeMap<String, (String, String)>,
    method_ret_types: BTreeMap<(String, String), String>,
    method_ret_types_multi: BTreeMap<(String, String), Vec<String>>,
    method_result_fns: BTreeMap<(String, String), (String, String)>,
    known_types: BTreeSet<String>,
    known_vars: BTreeMap<String, String>,
    struct_embeds: BTreeMap<String, Vec<String>>,
}

pub(crate) fn collect_sigs(file: &GoFile, raw_strings: bool) -> PkgSigs {
    let mut sigs = PkgSigs::default();
    for decl in &file.decls {
        match decl {
            Decl::Type(td) => {
                let sname = safe_ident(&td.name);
                match &td.ty {
                    GoType::Interface(methods) => {
                        if !go_any::is_concrete_interface_sig(methods) {
                            continue;
                        }
                        for (mname, sig) in methods {
                            let Some(m) = sig else { continue };
                            let mf = safe_ident(mname);
                            let res_fields: Vec<crate::go::ast::Field> = m
                                .results
                                .iter()
                                .cloned()
                                .map(|ty| crate::go::ast::Field { name: String::new(), ty })
                                .collect();
                            let rlist = if is_error_pair(&res_fields) {
                                sigs.method_result_fns.insert(
                                    (sname.clone(), mf.clone()),
                                    (result_type(&m.results[0]), "str".to_owned()),
                                );
                                vec![format!("Result<{}, str>", map_go_type(&m.results[0]))]
                            } else {
                                m.results.iter().map(result_type).collect()
                            };
                            if let [single] = rlist.as_slice() {
                                sigs.method_ret_types
                                    .insert((sname.clone(), mf.clone()), single.clone());
                            }
                            sigs.method_ret_types_multi
                                .insert((sname.clone(), mf), rlist);
                        }
                    }
                    _ => {
                        if let GoType::Struct(fields) = &td.ty {
                            let embeds: Vec<String> = fields
                                .iter()
                                .filter_map(|(fnm, fty)| {
                                    let sf = safe_ident(fnm);
                                    let ft = map_go_type(fty);
                                    (sf == ft).then_some(ft)
                                })
                                .collect();
                            if !embeds.is_empty() {
                                sigs.struct_embeds.insert(sname.clone(), embeds);
                            }
                        }
                        sigs.known_types.insert(sname);
                    }
                }
            }
            Decl::Func(f) => {
                let fname = safe_ident(&f.name);
                let ret = byte_strings::results(f, raw_strings);
                if let Some(recv) = &f.receiver {
                    let rbase = safe_ident(&receiver_base_name(&recv.ty));
                    if let [single] = ret.as_slice() {
                        sigs.method_ret_types
                            .insert((rbase.clone(), fname.clone()), single.clone());
                    }
                    sigs.method_ret_types_multi
                        .insert((rbase.clone(), fname.clone()), ret);
                    if is_error_pair(&f.results) {
                        sigs.method_result_fns.insert(
                            (rbase, fname),
                            (result_type(&f.results[0].ty), fn_err_type(f, raw_strings)),
                        );
                    }
                } else {
                    sigs.fn_ret_types.insert(fname.clone(), ret);
                    if is_error_pair(&f.results) {
                        sigs.result_fns
                            .insert(fname, (result_type(&f.results[0].ty), fn_err_type(f, raw_strings)));
                    }
                }
            }
            Decl::Var { name, ty, init, .. } if name != "_" => {
                let inferred = ty
                    .as_ref()
                    .map(map_go_type)
                    .or_else(|| init.as_ref().and_then(infer_simple_var_type));
                if let Some(t) = inferred {
                    sigs.known_vars.insert(safe_ident(name), t);
                }
            }
            _ => {}
        }
    }
    sigs
}

/// Function signature summary `(return_types, optional (ok_ty, err_ty))`.
type FnSig = (Vec<String>, Option<(String, String)>);

struct GoCtx {
    pkg_name: String,
    raw_strings: bool,
    byte_arrays: BTreeSet<String>,
    ro_globals: BTreeSet<String>,
    prefixes: BTreeSet<String>,
    clock: bool,
    helpers: BTreeSet<&'static str>,
    current_results: Vec<String>,
    em: PortEmitter,
    local_imports: super::FileImports,
    imported_sigs: BTreeMap<(usize, String), PkgSigs>,
    loop_cbs: BTreeMap<(String, String), loop_cb::LoopCb>,
    cur_type_params: BTreeSet<String>,
    imported_members: BTreeSet<String>,
    standard: super::FileImports,
    uses_lowercase: bool,
    /// Local variable simplified Slime types.
    local_types: Vec<BTreeMap<String, String>>,
    /// Local closure variable return-type tuples.
    closure_ret_types: Vec<BTreeMap<String, Vec<String>>>,
    /// Function return types for inference.
    fn_ret_types: BTreeMap<String, Vec<String>>,
    /// Function parameter types for literal coercion.
    fn_param_types: BTreeMap<String, Vec<String>>,
    /// Free functions with read-only nullable pointer params lowered to `Option<T>`.
    fn_nullable_params: BTreeMap<String, Vec<bool>>,
    /// Methods with read-only nullable pointer params lowered to `Option<T>`.
    method_nullable_params: BTreeMap<(String, String), Vec<bool>>,
    /// Known concrete variadic functions mapping name -> `(fixed_count, elem_ty)`.
    variadic_fns: BTreeMap<String, (usize, String)>,
    /// Active function's `Result` mode (`(T, error)` -> `Result<T, str>`).
    in_result_fn: bool,
    /// Functions lowered from `(T, error)` or `error` to `Result`.
    result_fns: BTreeMap<String, (String, String)>,
    /// Methods lowered from `(T, error)` or `error` to `Result`.
    method_result_fns: BTreeMap<(String, String), (String, String)>,
    /// Method full return type tuples keyed by `(receiver_type, method_name)`.
    method_ret_types_multi: BTreeMap<(String, String), Vec<String>>,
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
    /// Struct fields whose Go type is a function signature `(struct, field) -> (rets, err_pair)`.
    struct_fn_sigs: BTreeMap<(String, String), FnSig>,
    /// Local/parameter variables holding function types `var -> (rets, err_pair)`.
    local_fn_sigs: Vec<BTreeMap<String, FnSig>>,
    /// Defined/alias Go types (`type Map map[string]any`, `type sum32 uint32`).
    type_aliases: BTreeMap<String, GoType>,
    /// All concrete type names declared in the package (structs and defined types).
    known_types: BTreeSet<String>,
    /// Concrete `_GoAny` enum variants referenced across this package.
    go_any_variants: BTreeMap<String, String>,
    /// True when `_GoAny` is emitted as a parameter/closure type in this package.
    uses_go_any: bool,
    /// Generic type names declaring type parameters (omit bare annotations at use sites).
    generic_types: BTreeSet<String>,
    /// Concrete non-empty Go interfaces emitted as Slime traits (trait -> method names).
    concrete_traits: BTreeMap<String, Vec<String>>,
    /// Trait method signatures keyed by `(trait_name, method_name)` -> `(ok_ty, err_ty)` or `results`.
    trait_method_sigs: BTreeMap<(String, String), Vec<String>>,
    /// Method return types keyed by `(receiver_type, method_name)`.
    method_ret_types: BTreeMap<(String, String), String>,
    /// Constants known to be integers (for `iota` / `const` typing).
    const_types: BTreeMap<String, String>,
    /// Active method receiver identifier mapped to Slime `self`.
    recv_alias: Option<String>,
    /// Single-object non-nil non-escaping pointer params/receivers in current function.
    safe_ptrs: BTreeSet<String>,
    /// Read-only nullable pointer params lowered to `Option<T>` in current function.
    nullable_ptrs: BTreeSet<String>,
    /// True when the active Result-converted function assigns its named `error` slot.
    err_written: bool,
    /// Name of the active Result-converted function's named `error` slot, if any.
    err_var_name: Option<String>,
    /// True when the file imports `reflect`.
    file_uses_reflect: bool,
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
    emit_linked_with_sigs(
        file,
        comments,
        capacity_hint,
        path_label,
        is_test_file,
        local_imports,
        BTreeMap::new(),
    )
}

pub(crate) fn emit_linked_with_sigs(
    file: &GoFile,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
    local_imports: super::FileImports,
    imported_sigs: BTreeMap<(usize, String), PkgSigs>,
) -> PortModule {
    let comments_total = comments.len();
    let mut standard: super::FileImports = local_imports.keys().map(|&line| (line, BTreeMap::new())).collect();
    standard.entry(0).or_default();
    for (alias, path, line) in &file.imports {
        if matches!(
            path.as_str(),
            "strings" | "bytes" | "unicode" | "unicode/utf8" | "fmt" | "time" | "math/rand" | "math" | "math/bits" | "strconv"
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
    let pkg_name = file
        .package
        .strip_suffix("_test")
        .unwrap_or(&file.package)
        .to_owned();
    let mut ctx = GoCtx {
        pkg_name,
        raw_strings,
        byte_arrays: buffers::read_only_arrays(file),
        ro_globals: go_any::read_only_globals(file),
        prefixes: BTreeSet::new(),
        clock: false,
        helpers: BTreeSet::new(),
        current_results: vec![],
        standard,
        uses_lowercase: false,
        local_imports,
        imported_sigs,
        loop_cbs: loop_cb::collect_loop_cbs(file),
        cur_type_params: BTreeSet::new(),
        imported_members: BTreeSet::new(),
        em: PortEmitter::new(comments, capacity_hint),
        local_types: vec![BTreeMap::new()],
        closure_ret_types: vec![BTreeMap::new()],
        fn_ret_types: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        fn_nullable_params: BTreeMap::new(),
        method_nullable_params: BTreeMap::new(),
        variadic_fns: BTreeMap::new(),
        in_result_fn: false,
        result_fns: BTreeMap::new(),
        method_result_fns: BTreeMap::new(),
        method_ret_types_multi: BTreeMap::new(),
        cur_ret_ty: "()".to_owned(),
        results: Vec::new(),
        cur_iota: 0,
        in_test_file: is_test_file,
        for_posts: Vec::new(),
        struct_fields: BTreeMap::new(),
        struct_fn_sigs: BTreeMap::new(),
        local_fn_sigs: vec![BTreeMap::new()],
        type_aliases: BTreeMap::new(),
        known_types: BTreeSet::new(),
        go_any_variants: BTreeMap::new(),
        uses_go_any: false,
        generic_types: BTreeSet::new(),
        concrete_traits: BTreeMap::new(),
        trait_method_sigs: BTreeMap::new(),
        method_ret_types: BTreeMap::new(),
        const_types: BTreeMap::new(),
        recv_alias: None,
        safe_ptrs: BTreeSet::new(),
        nullable_ptrs: BTreeSet::new(),
        err_written: false,
        err_var_name: None,
        file_uses_reflect: go_any::uses_reflect(file),
        tmp_id: 0,
    };

    for decl in &file.decls {
        match decl {
            Decl::Type(td) => {
                let sname = safe_ident(&td.name);
                if !td.type_params.is_empty() {
                    ctx.generic_types.insert(sname.clone());
                }
                match &td.ty {
                    GoType::Struct(fields) => {
                        ctx.known_types.insert(sname.clone());
                        ctx.struct_fields.insert(
                            sname,
                            fields
                                .iter()
                                .map(|(fnm, fty)| (safe_ident(fnm), map_go_type(fty)))
                                .collect(),
                        );
                    }
                    GoType::Interface(methods) => {
                        if go_any::is_concrete_interface_sig(methods) {
                            ctx.concrete_traits.insert(
                                sname.clone(),
                                methods.iter().map(|(m, _)| safe_ident(m)).collect(),
                            );
                            for (mname, sig) in methods {
                                if let Some(m) = sig {
                                    let res_fields: Vec<crate::go::ast::Field> = m
                                        .results
                                        .iter()
                                        .cloned()
                                        .map(|ty| crate::go::ast::Field { name: String::new(), ty })
                                        .collect();
                                    let mf = safe_ident(mname);
                                    let rlist = if is_error_pair(&res_fields) {
                                        ctx.method_result_fns.insert(
                                            (sname.clone(), mf.clone()),
                                            (result_type(&m.results[0]), "str".to_owned()),
                                        );
                                        vec![format!("Result<{}, str>", map_go_type(&m.results[0]))]
                                    } else {
                                        m.results.iter().map(result_type).collect()
                                    };
                                    if let [single] = rlist.as_slice() {
                                        ctx.method_ret_types
                                            .insert((sname.clone(), mf.clone()), single.clone());
                                    }
                                    ctx.method_ret_types_multi
                                        .insert((sname.clone(), mf.clone()), rlist.clone());
                                    ctx.trait_method_sigs
                                        .insert((sname.clone(), mf), rlist);
                                }
                            }
                        }
                    }
                    other => {
                        ctx.known_types.insert(sname.clone());
                        ctx.type_aliases.insert(sname, other.clone());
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
                    let rbase = safe_ident(&receiver_base_name(&recv.ty));
                    if let [single] = ret.as_slice() {
                        ctx.method_ret_types
                            .insert((rbase.clone(), fname.clone()), single.clone());
                    }
                    ctx.method_ret_types_multi
                        .insert((rbase.clone(), fname.clone()), ret.clone());
                    if is_error_pair(&f.results) {
                        ctx.method_result_fns.insert(
                            (rbase, fname.clone()),
                            (result_type(&f.results[0].ty), fn_err_type(f, raw_strings)),
                        );
                    }
                } else {
                    ctx.fn_ret_types.insert(fname.clone(), ret);
                    if is_error_pair(&f.results) {
                        ctx.result_fns.insert(
                            fname.clone(),
                            (result_type(&f.results[0].ty), fn_err_type(f, raw_strings)),
                        );
                    }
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
                    .insert(fname.clone(), f.params.iter().map(|p| byte_strings::input(&p.ty, raw_strings)).collect());
                let nulls = go_any::nullable_ptr_params(f);
                if !nulls.is_empty() {
                    let flags: Vec<bool> = f
                        .params
                        .iter()
                        .map(|p| nulls.contains(&safe_ident(&p.name)))
                        .collect();
                    if let Some(recv) = &f.receiver {
                        let rbase = safe_ident(&receiver_base_name(&recv.ty));
                        ctx.method_nullable_params.insert((rbase, fname), flags);
                    } else {
                        ctx.fn_nullable_params.insert(fname, flags);
                    }
                }
            }
            Decl::Const { name, ty, value, .. } => {
                let t = ty
                    .as_ref()
                    .map(map_go_type)
                    .or_else(|| match value {
                        Expr::Float(..) => Some("f64".to_owned()),
                        Expr::Str(..) => Some("str".to_owned()),
            Expr::ByteStr(..) => Some("Vec<u8>".to_owned()),
                        _ => Some("i64".to_owned()),
                    })
                    .unwrap_or_else(|| "i64".to_owned());
                ctx.const_types.insert(safe_ident(name), t);
            }
            Decl::Var { name, ty, init, .. } => {
                let sname = safe_ident(name);
                if name != "_" && !ctx.byte_arrays.contains(&sname) {
                    let inferred = ty
                        .as_ref()
                        .map(map_go_type)
                        .or_else(|| init.as_ref().and_then(infer_simple_var_type));
                    if let Some(t) = inferred {
                        ctx.const_types.insert(sname, t);
                    }
                }
            }
        }
    }

    let mut ctx_known = ctx.known_types.clone();
    for sigs in ctx.imported_sigs.values() {
        ctx_known.extend(sigs.known_types.iter().cloned());
    }
    ctx.known_types = ctx_known;
    for decl in &file.decls {
        if let Decl::Type(td) = decl {
            if let GoType::Struct(fields) = &td.ty {
                let sname = safe_ident(&td.name);
                for (fnm, fty) in fields {
                    if let Some(sig) = extract_fn_sig(fty, &ctx.type_aliases) {
                        ctx.struct_fn_sigs.insert((sname.clone(), safe_ident(fnm)), sig);
                    }
                }
            }
        }
    }
    // Second pass: infer package-level `var` types once all functions, types,
    // and cross-package signatures are collected (e.g. `var p = pkg.MustBuild[G]()`).
    for decl in &file.decls {
        if let Decl::Var { name, ty: None, init: Some(init), .. } = decl {
            let sname = safe_ident(name);
            if name != "_" && !ctx.byte_arrays.contains(&sname) && !ctx.const_types.contains_key(&sname) {
                if let Some(t) = ctx.infer_expr_type(init) {
                    ctx.const_types.insert(sname, t);
                }
            }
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
                    .or_else(|| init.as_ref().and_then(|e| ctx.infer_expr_type(e)))
                    .unwrap_or_else(|| "i64".to_owned());
                if !ctx.ro_globals.contains(&array) {
                    ctx.em
                        .diag("M_GO_VAR_GLOBAL", *line, format!("package-level Go var `{name}` requires explicit state"));
                }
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
    let go_any_def = go_any::render_go_any_enum(&ctx.go_any_variants, ctx.uses_go_any);
    if !go_any_def.is_empty() {
        ctx.em.out.push_str(&go_any_def);
    }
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

fn fn_err_type(f: &FuncDecl, raw_strings: bool) -> String {
    if raw_strings {
        return "String".to_owned();
    }
    let named_err = f
        .results
        .iter()
        .find(|r| matches!(&r.ty, GoType::Named(n) if n == "error") && !r.name.is_empty())
        .map(|r| safe_ident(&r.name));
    let written = f.body.as_deref().is_some_and(|body| {
        named_err.as_deref().is_some_and(|ename| {
            let mut w = BTreeSet::new();
            collect_mut_targets(body, &mut w);
            w.contains(ename)
        })
    });
    if written {
        "String".to_owned()
    } else {
        "str".to_owned()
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
                } else if fields.iter().any(|(_, ty)| !is_copy_slime_ty(&map_go_type(ty))) {
                    self.em.writeln(&format!("pub struct {sname}{tparams} {{"));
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
                let all_concrete = go_any::is_concrete_interface_sig(methods);
                if !all_concrete && !methods.is_empty() {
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
                        let res_fields: Vec<crate::go::ast::Field> = m
                            .results
                            .iter()
                            .cloned()
                            .map(|ty| crate::go::ast::Field { name: String::new(), ty })
                            .collect();
                        let ret = if is_error_pair(&res_fields) {
                            format!(" -> Result<{}, str>", map_go_type(&m.results[0]))
                        } else {
                            match m.results.as_slice() {
                                [] => String::new(),
                                [r] => format!(" -> {}", map_go_type(r)),
                                rs => format!(
                                    " -> ({})",
                                    rs.iter().map(map_go_type).collect::<Vec<_>>().join(", ")
                                ),
                            }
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
        let mut fn_sig_scope = BTreeMap::new();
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
        let fn_uses_reflect = self.file_uses_reflect
            && (f.params.iter().any(|p| go_any::ty_uses_reflect(&p.ty))
                || f.body.as_deref().is_some_and(go_any::body_uses_reflect));
        let prev_safe_ptrs = std::mem::replace(&mut self.safe_ptrs, go_any::safe_value_ptrs(f));
        let prev_null_ptrs = std::mem::replace(&mut self.nullable_ptrs, go_any::nullable_ptr_params(f));
        let prev_tparams = std::mem::replace(
            &mut self.cur_type_params,
            f.type_params.iter().map(|p| safe_ident(p)).collect(),
        );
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
            if let GoType::Interface(ms) = &p.ty {
                if !ms.is_empty() || fn_uses_reflect {
                    self.em
                        .diag("M_GO_INTERFACE", f.line, format!("interface parameter `{}` requires trait bound", p.name));
                }
            }
            let pname = safe_ident(&p.name);
            let ty = if self.nullable_ptrs.contains(&pname) {
                format!("Option<{}>", byte_strings::input(&p.ty, self.raw_strings))
            } else if matches!(&p.ty,GoType::Ptr(inner) if matches!(inner.as_ref(),GoType::Named(n) if n=="testing.B"))
            {
                self.helpers.insert(library::BENCH);
                "_GoBenchmark".into()
            } else if go_any::is_empty_interface(&p.ty) && !fn_uses_reflect {
                self.uses_go_any = true;
                "_GoAny".to_owned()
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
            if let Some(sig) = extract_fn_sig(&p.ty, &self.type_aliases) {
                fn_sig_scope.insert(pname.clone(), sig);
            }
            scope.insert(pname.clone(), ty.clone());
            params_out.push(format!("{kw}{pname}: {ty}"));
        }

        self.current_results = byte_strings::results(f, self.raw_strings);
        let named_err = f
            .results
            .iter()
            .find(|r| matches!(&r.ty, GoType::Named(n) if n == "error") && !r.name.is_empty())
            .map(|r| safe_ident(&r.name));
        let err_written = f.body.as_deref().is_some_and(|body| {
            named_err.as_deref().is_some_and(|ename| {
                let mut written = BTreeSet::new();
                collect_mut_targets(body, &mut written);
                written.contains(ename)
            })
        });
        let (ret_clause, in_res, ok_ty) = if is_error_pair(&f.results) {
            self.em.result_conversions += 1;
            let ok = map_go_type(&f.results[0].ty);
            let err_t = if self.raw_strings || err_written { "String" } else { "str" };
            (format!(" -> Result<{ok}, {err_t}>"), true, ok)
        } else if f.results.len() == 1 {
            if matches!(&f.results[0].ty, GoType::Named(n) if n == "error") {
                self.em.result_conversions += 1;
                let error = if self.raw_strings || err_written { "String" } else { "str" };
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
        let prev_err_var = self.err_var_name.take();
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, ok_ty);
        self.in_result_fn = in_res;
        self.err_written = err_written;
        self.err_var_name = if self.err_written { named_err } else { None };
        self.results.clone_from(&f.results);
        self.local_types.push(scope);
        self.local_fn_sigs.push(fn_sig_scope);
        self.closure_ret_types.push(BTreeMap::new());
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
            if let Some(ename) = self.err_var_name.clone() {
                let opt_e = "Option<String>";
                self.bind_local(&ename, opt_e.to_owned());
                self.em.writeln(&format!("let mut {ename}: {opt_e} = None"));
            }
            self.emit_stmts(body);
        }

        if self.clock {
            self.em.out.insert_str(effects_pos, " uses { Clock }");
            self.em.capabilities.insert("Clock".to_owned());
        }
        self.local_types.pop();
        self.local_fn_sigs.pop();
        self.closure_ret_types.pop();
        self.in_result_fn = prev_res;
        self.err_written = prev_err_written;
        self.err_var_name = prev_err_var;
        self.safe_ptrs = prev_safe_ptrs;
        self.nullable_ptrs = prev_null_ptrs;
        self.cur_type_params = prev_tparams;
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

    fn lookup_fn_sig(&self, name: &str) -> Option<FnSig> {
        for scope in self.local_fn_sigs.iter().rev() {
            if let Some(sig) = scope.get(name) {
                return Some(sig.clone());
            }
        }
        None
    }

    fn lookup_closure_ret(&self, name: &str) -> Option<Vec<String>> {
        for scope in self.closure_ret_types.iter().rev() {
            if let Some(ret) = scope.get(name) {
                return Some(ret.clone());
            }
        }
        None
    }

    fn resolve_map_type(&self, ty_name: &str) -> Option<(String, String)> {
        if let Some(pair) = parse_map_type(ty_name) {
            return Some(pair);
        }
        let mut cur = ty_name.to_owned();
        for _ in 0..8 {
            let alias = self.type_aliases.get(&cur)?;
            match alias {
                GoType::Map(k, v) => return Some((map_go_type(k), map_go_type(v))),
                GoType::Named(next) => cur = safe_ident(next.rsplit('.').next().unwrap_or(next)),
                _ => return None,
            }
        }
        None
    }

    fn resolve_slice_elem(&self, ty_name: &str) -> Option<String> {
        if let Some(inner) = ty_name.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
            return Some(inner.to_owned());
        }
        let mut cur = ty_name.to_owned();
        for _ in 0..8 {
            let alias = self.type_aliases.get(&cur)?;
            match alias {
                GoType::Slice(inner) | GoType::Array(_, inner) => return Some(map_go_type(inner)),
                GoType::Named(next) => cur = safe_ident(next.rsplit('.').next().unwrap_or(next)),
                _ => return None,
            }
        }
        None
    }

    fn embedded_types(&self, ty_name: &str) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut out = Vec::new();
        let mut queue = vec![ty_name.to_owned()];
        while let Some(cur) = queue.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            out.push(cur.clone());
            if let Some(fields) = self.struct_fields.get(&cur) {
                for (n, t) in fields {
                    if n == t && !visited.contains(t) {
                        queue.push(t.clone());
                    }
                }
            }
            for sigs in self.imported_sigs.values() {
                if let Some(embeds) = sigs.struct_embeds.get(&cur) {
                    for e in embeds {
                        if !visited.contains(e) {
                            queue.push(e.clone());
                        }
                    }
                }
            }
        }
        out
    }

    fn lookup_struct_field(&self, ty_name: &str, field: &str) -> Option<String> {
        for cur in self.embedded_types(ty_name) {
            if let Some(fields) = self.struct_fields.get(&cur) {
                if let Some((_, t)) = fields.iter().find(|(n, _)| n == field) {
                    return Some(t.clone());
                }
            }
        }
        None
    }

    fn lookup_method_result(&self, bty: &str, mkey: &str) -> Option<(String, String)> {
        for cur in self.embedded_types(bty) {
            let key = (cur.clone(), mkey.to_owned());
            if let Some(sig) = self.method_result_fns.get(&key) {
                return Some(sig.clone());
            }
            if let Some((_, Some(sig))) = self.struct_fn_sigs.get(&key) {
                return Some(sig.clone());
            }
            if let Some(sig) = self
                .imported_sigs
                .values()
                .find_map(|s| s.method_result_fns.get(&key).cloned())
            {
                return Some(sig);
            }
            if let Some([r]) = self.trait_method_sigs.get(&key).map(Vec::as_slice) {
                if let Some(inner) = r.strip_prefix("Result<").and_then(|s| s.strip_suffix(", str>")) {
                    return Some((inner.to_owned(), "str".to_owned()));
                }
            }
        }
        None
    }

    fn lookup_method_multi(&self, bty: &str, mkey: &str) -> Option<Vec<String>> {
        for cur in self.embedded_types(bty) {
            let key = (cur, mkey.to_owned());
            if let Some(rs) = self.method_ret_types_multi.get(&key) {
                return Some(rs.clone());
            }
            if let Some((rs, _)) = self.struct_fn_sigs.get(&key) {
                return Some(rs.clone());
            }
            if let Some(rs) = self
                .imported_sigs
                .values()
                .find_map(|s| s.method_ret_types_multi.get(&key).cloned())
            {
                return Some(rs);
            }
            if let Some(rs) = self.trait_method_sigs.get(&key) {
                return Some(rs.clone());
            }
        }
        None
    }

    fn lookup_method_ret(&self, bty: &str, mkey: &str) -> Option<String> {
        for cur in self.embedded_types(bty) {
            let key = (cur, mkey.to_owned());
            if let Some(rt) = self.method_ret_types.get(&key) {
                return Some(rt.clone());
            }
            if let Some(rt) = self
                .imported_sigs
                .values()
                .find_map(|s| s.method_ret_types.get(&key).cloned())
            {
                return Some(rt);
            }
            if let Some(([single], None)) = self.struct_fn_sigs.get(&key).map(|(r, e)| (r.as_slice(), e)) {
                return Some(single.clone());
            }
            if let Some([single]) = self.trait_method_sigs.get(&key).map(Vec::as_slice) {
                return Some(single.clone());
            }
        }
        None
    }

    fn stdlib_result_sig(&self, base: &Expr, meth: &str, ln: usize) -> Option<(String, String)> {
        if self.imported(base, ln, "strconv") {
            return match meth {
                "Atoi" | "ParseInt" => Some(("i64".to_owned(), "str".to_owned())),
                "ParseUint" => Some(("u64".to_owned(), "str".to_owned())),
                "ParseFloat" => Some(("f64".to_owned(), "str".to_owned())),
                "ParseBool" => Some(("bool".to_owned(), "str".to_owned())),
                "Unquote" => Some(("String".to_owned(), "str".to_owned())),
                _ => None,
            };
        }
        None
    }

    fn imported_pkg_sigs(&self, base: &Expr, line: usize) -> Option<&PkgSigs> {
        let Expr::Ident(pkg, _) = base else {
            return None;
        };
        if self.lookup_type(&safe_ident(pkg)).is_some() {
            return None;
        }
        // Match the nearest import line at or before `line` with this local alias.
        self.imported_sigs
            .iter()
            .filter(|((imp_line, alias), _)| *imp_line <= line && alias == pkg)
            .max_by_key(|((imp_line, _), _)| *imp_line)
            .map(|(_, sigs)| sigs)
    }

    fn stdlib_multi_sig(&self, base: &Expr, meth: &str, ln: usize) -> Option<Vec<String>> {
        if self.imported(base, ln, "math/rand") && meth == "Read" {
            return Some(vec!["i64".into(), "Option<String>".into()]);
        }
        if self.imported(base, ln, "unicode/utf8")
            && matches!(
                meth,
                "DecodeRune" | "DecodeLastRune" | "DecodeRuneInString" | "DecodeLastRuneInString"
            )
        {
            return Some(vec!["i32".into(), "i64".into()]);
        }
        if self.imported(base, ln, "strings") {
            return match meth {
                "Cut" => Some(vec!["str".into(), "str".into(), "bool".into()]),
                "CutPrefix" | "CutSuffix" => Some(vec!["str".into(), "bool".into()]),
                _ => None,
            };
        }
        if self.imported(base, ln, "bytes") {
            return match meth {
                "Cut" => Some(vec!["[u8]".into(), "[u8]".into(), "bool".into()]),
                "CutPrefix" | "CutSuffix" => Some(vec!["[u8]".into(), "bool".into()]),
                _ => None,
            };
        }
        if self.imported(base, ln, "math/bits") {
            return match meth {
                "Add32" | "Sub32" | "Mul32" | "Div32" => Some(vec!["u32".into(), "u32".into()]),
                "Add64" | "Add" | "Sub64" | "Sub" | "Mul64" | "Mul" | "Div64" | "Div" => {
                    Some(vec!["u64".into(), "u64".into()])
                }
                _ => None,
            };
        }
        None
    }

    fn resolve_receiver_type(&self, base: &Expr) -> Option<String> {
        if let Expr::Ident(n, _) = base {
            let sn = safe_ident(n);
            if self.recv_alias.as_deref() == Some(sn.as_str()) {
                return self.lookup_type(&sn);
            }
        }
        self.infer_expr_type(base)
    }

    fn eval_const_index(&self, e: &Expr) -> Option<usize> {
        match e {
            Expr::Int(raw, _) => {
                let clean = raw.replace('_', "");
                if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
                    usize::from_str_radix(hex, 16).ok()
                } else if let Some(oct) = clean.strip_prefix("0o").or_else(|| clean.strip_prefix("0O")) {
                    usize::from_str_radix(oct, 8).ok()
                } else if let Some(bin) = clean.strip_prefix("0b").or_else(|| clean.strip_prefix("0B")) {
                    usize::from_str_radix(bin, 2).ok()
                } else {
                    clean.parse::<usize>().ok()
                }
            }
            Expr::Rune(r, _) => Some(rune_codepoint(r) as usize),
            _ => None,
        }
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
            if let (Expr::TypeAssert(inner, ty_name, assert_ln), 2) = (call, names.len()) {
                self.emit_type_assert_ok(names, declared, &temps, inner, ty_name, *assert_ln);
                return;
            }
            if let (Expr::Index(base, key, _), [val_name, ok_name]) = (call, names) {
                if let Some((k_ty, v_ty)) = self.infer_expr_type(base).and_then(|t| self.resolve_map_type(&t)) {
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
            if let Expr::Unary("<-", ch, _) = call {
                let elem = self
                    .infer_expr_type(ch)
                    .and_then(|t| t.strip_prefix("Chan<")?.strip_suffix('>').map(str::to_owned));
                types.extend([elem, Some("bool".to_owned())]);
            }
            if let Expr::Call(callee, _, _) = call {
                // Unwrap single-type-arg generic call syntax parsed as `Index(fn_expr, type_arg)`.
                let effective_callee = match callee.as_ref() {
                    Expr::Index(inner, _, _) => inner.as_ref(),
                    other => other,
                };
                if let Expr::Selector(base, meth, ln) = effective_callee {
                    if let Some(sig) = self.stdlib_multi_sig(base, meth, *ln) {
                        if sig.len() == names.len() {
                            types.extend(sig.into_iter().map(Some));
                        }
                    }
                }
                let result_sig = match effective_callee {
                    Expr::Ident(name, _) => {
                        let key = safe_ident(name);
                        self.result_fns
                            .get(&key)
                            .cloned()
                            .or_else(|| self.lookup_fn_sig(&key).and_then(|(_, r)| r))
                    }
                    Expr::Selector(base, meth, ln) => {
                        let mkey = safe_ident(meth);
                        if let Some(sig) = self.stdlib_result_sig(base, meth, *ln) {
                            Some(sig)
                        } else if let Some(sig) = self.imported_pkg_sigs(base, *ln).and_then(|s| s.result_fns.get(&mkey).cloned()) {
                            Some(sig)
                        } else if matches!(base.as_ref(), Expr::Ident(p, _) if !self.pkg_name.is_empty() && p == &self.pkg_name && self.lookup_type(&safe_ident(p)).is_none()) {
                            self.result_fns.get(&mkey).cloned()
                        } else {
                            self.resolve_receiver_type(base)
                                .and_then(|bty| self.lookup_method_result(&bty, &mkey))
                        }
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
                if types.is_empty() {
                    if let Expr::Ident(name, _) = effective_callee {
                        let key = safe_ident(name);
                        if let Some(results) = self.fn_ret_types.get(&key) {
                            if results.len() == names.len() {
                                types.extend(results.iter().cloned().map(Some));
                            }
                        } else if let Some(results) = self.lookup_closure_ret(&key) {
                            if results.len() == names.len() {
                                types.extend(results.into_iter().map(Some));
                            }
                        } else if let Some((results, _)) = self.lookup_fn_sig(&key) {
                            if results.len() == names.len() {
                                types.extend(results.into_iter().map(Some));
                            }
                        }
                    } else if let Expr::Selector(base, meth, sel_ln) = effective_callee {
                        let mkey = safe_ident(meth);
                        if let Some(results) = self.imported_pkg_sigs(base, *sel_ln).and_then(|s| s.fn_ret_types.get(&mkey)) {
                            if results.len() == names.len() {
                                types.extend(results.iter().cloned().map(Some));
                            }
                        } else if matches!(base.as_ref(), Expr::Ident(p, _) if !self.pkg_name.is_empty() && p == &self.pkg_name && self.lookup_type(&safe_ident(p)).is_none()) {
                            if let Some(results) = self.fn_ret_types.get(&mkey) {
                                if results.len() == names.len() {
                                    types.extend(results.iter().cloned().map(Some));
                                }
                            }
                        } else if let Some(bty) = self.resolve_receiver_type(base) {
                            if let Some(results) = self.lookup_method_multi(&bty, &mkey) {
                                if results.len() == names.len() {
                                    types.extend(results.into_iter().map(Some));
                                }
                            }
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
                    if let Expr::FuncLit { results, .. } = &rhs[0] {
                        let crets: Vec<String> = results.iter().map(|r| result_type(&r.ty)).collect();
                        if let Some(scope) = self.closure_ret_types.last_mut() {
                            scope.insert(sname.clone(), crets);
                        }
                    }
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
                            if let Some((k_ty, v_ty)) = self.infer_expr_type(base).and_then(|t| self.resolve_map_type(&t)) {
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
                    if ls == "_" && *op == "=" {
                        self.em.writeln(&format!("let _ = {rs}"));
                        return;
                    }
                    if *op == "=" && self.err_var_name.as_deref() == Some(ls.as_str()) {
                        let wrapped = if matches!(&rhs[0], Expr::Ident(n, _) if n == "nil") {
                            "None".to_owned()
                        } else {
                            let es = self.render_expr(&rhs[0], Some("str"));
                            format!("Some(String.from({es}))")
                        };
                        self.em.writeln(&format!("{ls} = {wrapped}"));
                        return;
                    }
                    self.em.writeln(&format!("{ls} {op} {rs}"));
                } else {
                    let all_safe_places = lhs.iter().all(|e| matches!(e, Expr::Ident(..) | Expr::Index(..) | Expr::Selector(..)));
                    if !all_safe_places {
                        self.em.diag("M_GO_ASSIGN_PLACE", *line, "parallel assignment requires stabilizing indexed or indirect destinations");
                    }
                    let mut map_targets: Vec<Option<(String, String)>> = Vec::with_capacity(lhs.len());
                    let mut names = Vec::with_capacity(lhs.len());
                    for e in lhs {
                        if let Expr::Index(base, idx, _) = e {
                            if let Some((k_ty, _)) = self.infer_expr_type(base).and_then(|t| self.resolve_map_type(&t)) {
                                let bs = self.render_expr(base, None);
                                let ks = self.render_expr(idx, Some(&k_ty));
                                let ktmp = self.next_tmp("mk");
                                self.em.writeln(&format!("let {ktmp} = {ks}"));
                                map_targets.push(Some((bs, ktmp)));
                                names.push("_".to_owned());
                                continue;
                            }
                            let bs = self.render_expr(base, None);
                            let it = self.index_bound(idx);
                            let itmp = self.next_tmp("idx");
                            self.em.writeln(&format!("let {itmp} = {it}"));
                            map_targets.push(None);
                            names.push(format!("{bs}[{itmp}]"));
                        } else {
                            map_targets.push(None);
                            names.push(self.render_expr(e, None));
                        }
                    }
                    if map_targets.iter().any(Option::is_some) {
                        if rhs.len() != lhs.len() {
                            self.em.diag("M_GO_ASSIGN_PLACE", *line, "parallel map assignment with multi-result call requires manual review");
                            self.emit_parallel(&names, &vec![false; names.len()], rhs, *line, None);
                        } else {
                            let mut vals = Vec::with_capacity(rhs.len());
                            for (i, expr) in rhs.iter().enumerate() {
                                let vt = self.next_tmp("mv");
                                let v = self.render_expr(expr, None);
                                self.em.writeln(&format!("let {vt} = {v}"));
                                vals.push((i, vt));
                            }
                            for (i, vt) in vals {
                                if let Some((b, kt)) = &map_targets[i] {
                                    self.em.writeln(&format!("{b}.insert({kt}, {vt})"));
                                } else if names[i] != "_" {
                                    self.em.writeln(&format!("{} = {vt}", names[i]));
                                }
                            }
                        }
                    } else {
                        self.emit_parallel(&names, &vec![false; names.len()], rhs, *line, None);
                    }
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
                let elem = ty.as_deref().and_then(|t| self.resolve_slice_elem(t));
                if let Some((k_ty, v_ty)) = ty.as_deref().and_then(|t| self.resolve_map_type(t)) {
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
                if let (None, Some(value), Some(item)) = (&k, &v, &elem) {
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
                            .as_deref()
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
                init,
                tag,
                type_bind,
                is_type_switch,
                cases,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if let Some(i_stmt) = init {
                    self.emit_stmt(i_stmt);
                }
                if *is_type_switch {
                    if let Some(t) = tag {
                        if self.emit_type_switch(t, type_bind.as_deref(), cases, *line) {
                            return;
                        }
                    }
                    self.em
                        .diag("M_GO_TYPE_SWITCH", *line, "Go type switch requires Slime enum match");
                    let ts = tag
                        .as_ref()
                        .map(|t| match t {
                            Expr::TypeAssert(inner, _, _) => self.render_expr(inner, None),
                            other => self.render_expr(other, None),
                        })
                        .unwrap_or_default();
                    self.em.writeln(&format!("match {ts} {{"));
                    self.em.indent += 1;
                    let mut has_default = false;
                    for case in cases {
                        let pat = if case.exprs.is_empty() {
                            has_default = true;
                            "_".to_owned()
                        } else {
                            case.exprs
                                .iter()
                                .map(|e| go_any::expr_as_type_name(e).unwrap_or_else(|| "_".to_owned()))
                                .collect::<Vec<_>>()
                                .join(" | ")
                        };
                        self.em.writeln(&format!("/* case {pat} */ _ => {{"));
                        self.em.indent += 1;
                        self.local_types.push(BTreeMap::new());
                        self.local_fn_sigs.push(BTreeMap::new());
                        self.closure_ret_types.push(BTreeMap::new());
                        self.emit_stmts(&case.body);
                        self.closure_ret_types.pop();
                        self.local_fn_sigs.pop();
                        self.local_types.pop();
                        self.em.indent -= 1;
                        self.em.writeln("},");
                    }
                    if !has_default {
                        self.em.writeln("_ => {},");
                    }
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    return;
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
                        self.local_types.push(BTreeMap::new());
                        self.local_fn_sigs.push(BTreeMap::new());
                        self.closure_ret_types.push(BTreeMap::new());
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
                        self.closure_ret_types.pop();
                        self.local_fn_sigs.pop();
                        self.local_types.pop();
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
                    // Empty `fallthrough`-only cases merge their conditions with the next case via `||`.
                    let mut pending_conds: Vec<String> = Vec::new();
                    let mut emitted_branch = false;
                    for (idx, case) in cases.iter().enumerate() {
                        if !case.exprs.is_empty()
                            && idx + 1 < cases.len()
                            && matches!(case.body.as_slice(), [Stmt::Fallthrough(_)])
                        {
                            for e in &case.exprs {
                                pending_conds.push(self.render_expr(e, Some("bool")));
                            }
                            continue;
                        }
                        if case.exprs.is_empty() {
                            if emitted_branch {
                                self.em.writeln("} else {");
                            } else {
                                self.em.writeln("{");
                            }
                            pending_conds.clear();
                        } else {
                            let mut parts = std::mem::take(&mut pending_conds);
                            for e in &case.exprs {
                                parts.push(self.render_expr(e, Some("bool")));
                            }
                            let cond = parts.join(" || ");
                            if !emitted_branch {
                                self.em.writeln(&format!("if {cond} {{"));
                            } else {
                                self.em.writeln(&format!("}} else if {cond} {{"));
                            }
                        }
                        emitted_branch = true;
                        self.em.indent += 1;
                        self.local_types.push(BTreeMap::new());
                        self.local_fn_sigs.push(BTreeMap::new());
                        self.closure_ret_types.push(BTreeMap::new());
                        for cs in &case.body {
                            self.emit_stmt(cs);
                        }
                        self.closure_ret_types.pop();
                        self.local_fn_sigs.pop();
                        self.local_types.pop();
                        self.em.indent -= 1;
                    }
                    if emitted_branch {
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
                        let et = if self.err_written || self.raw_strings { "String" } else { "str" };
                        let err_val = self.render_expr(&exprs[1], Some(et));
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
                    } else if self.results.iter().any(|r| r.name.is_empty() || r.name == "_") {
                        self.em.diag("M_GO_NAMED_RESULT", *line, "bare return requires explicit error or blank result handling");
                        self.em.writeln("return");
                    } else if self.in_result_fn && self.err_written {
                        if let Some(ename) = self.err_var_name.clone() {
                            let val_names: Vec<String> = self
                                .results
                                .iter()
                                .filter(|r| !matches!(&r.ty, GoType::Named(n) if n == "error"))
                                .map(|r| safe_ident(&r.name))
                                .collect();
                            let ok_expr = match val_names.as_slice() {
                                [] => "()".to_owned(),
                                [one] => one.clone(),
                                many => format!("({})", many.join(", ")),
                            };
                            self.em.writeln(&format!(
                                "match {ename} {{ Some(_go_e) => return Err(_go_e), None => return Ok({ok_expr}) }}"
                            ));
                        } else {
                            self.em.diag("M_GO_NAMED_RESULT", *line, "bare return requires explicit error or blank result handling");
                            self.em.writeln("return");
                        }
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
                if self.try_inline_loop_cb(expr, *line) {
                    return;
                }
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
            Stmt::Type(tds) => {
                for td in tds {
                    self.em.flush_comments_before(td.line);
                    let sname = safe_ident(&td.name);
                    if let GoType::Struct(fields) = &td.ty {
                        self.known_types.insert(sname.clone());
                        self.struct_fields.insert(
                            sname,
                            fields
                                .iter()
                                .map(|(fnm, fty)| (safe_ident(fnm), map_go_type(fty)))
                                .collect(),
                        );
                    }
                    self.emit_type_decl(&td.name, &td.type_params, &td.ty, td.line);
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
            Expr::ByteStr(..) => Some("Vec<u8>".to_owned()),
            Expr::Rune(..) => Some("i32".to_owned()),
            Expr::Index(base, _, _) => {
                if let Expr::Ident(n, _) = base.as_ref() {
                    let id = safe_ident(n);
                    if self.byte_arrays.contains(&id) && self.lookup_type(&id).is_none() {
                        return Some("u8".into());
                    }
                }
                let base = self.infer_expr_type(base)?;
                if let Some((_, v_ty)) = self.resolve_map_type(&base) {
                    return Some(v_ty);
                }
                match base.as_str() {
                    "str" | "String" | "[u8]" | "_GoString" => Some("u8".into()),
                    _ => self.resolve_slice_elem(&base),
                }
            }
            Expr::Slice(base, _, _, cap_eq_hi, _) => self.infer_expr_type(base).map(|ty| {
                if *cap_eq_hi && ty.starts_with("Vec<") {
                    return ty;
                }
                match ty.as_str() {
                    "Vec<u8>" | "_GoString" => "[u8]".to_owned(),
                    "String" => "str".to_owned(),
                    other => self
                        .resolve_slice_elem(other)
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
                if let Some(sigs) = self.imported_pkg_sigs(base, *line) {
                    if let Some(vt) = sigs.known_vars.get(&safe_ident(field)) {
                        return Some(vt.clone());
                    }
                }
                let ty = self.infer_expr_type(base)?;
                self.lookup_struct_field(&ty, &safe_ident(field))
            }
            Expr::Call(callee, args, _) => {
                let effective_callee = match callee.as_ref() {
                    Expr::Index(inner, _, _) => inner.as_ref(),
                    other => other,
                };
                if let Some(t) = self.library_type(effective_callee, args) {
                    return Some(t);
                }
                if matches!(effective_callee, Expr::Selector(base, name, line)
                    if name == "EncodeRune" && self.imported(base, *line, "unicode/utf8"))
                {
                    return Some("i64".into());
                }
                if matches!(effective_callee, Expr::Selector(base, name, line)
                    if name == "ToLower" && self.imported(base, *line, "strings")) {
                    return Some("String".to_owned());
                }
                if let Expr::TypeArg(GoType::Slice(inner), _) = effective_callee {
                    if args.len() == 1
                        && matches!(inner.as_ref(), GoType::Named(n) if n == "byte" || n == "uint8")
                    {
                        return Some("Vec<u8>".to_owned());
                    }
                }
                if let Expr::Ident(n, _) = effective_callee {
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
                    let key = safe_ident(n);
                    if let Some([single]) = self.fn_ret_types.get(&key).map(Vec::as_slice) {
                        return Some(single.clone());
                    }
                    if let Some([single]) = self.lookup_closure_ret(&key).as_deref() {
                        return Some(single.clone());
                    }
                    if let Some(([single], None)) = self.lookup_fn_sig(&key).as_ref().map(|(r, e)| (r.as_slice(), e)) {
                        return Some(single.clone());
                    }
                }
                if let Expr::Selector(base, meth, sel_ln) = effective_callee {
                    let mkey = safe_ident(meth);
                    if let Some(sigs) = self.imported_pkg_sigs(base, *sel_ln) {
                        if let Some([single]) = sigs.fn_ret_types.get(&mkey).map(Vec::as_slice) {
                            return Some(single.clone());
                        }
                    }
                    if matches!(base.as_ref(), Expr::Ident(p, _) if !self.pkg_name.is_empty() && p == &self.pkg_name && self.lookup_type(&safe_ident(p)).is_none()) {
                        if let Some([single]) = self.fn_ret_types.get(&mkey).map(Vec::as_slice) {
                            return Some(single.clone());
                        }
                    }
                    if let Some(bty) = self.resolve_receiver_type(base) {
                        if let Some(rt) = self.lookup_method_ret(&bty, &mkey) {
                            return Some(rt);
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
            Expr::Unary("*", inner, _) => {
                if let Expr::Ident(n, _) = inner.as_ref() {
                    if let Some(t) = self.lookup_type(&safe_ident(n)) {
                        if let Some(inner_t) = t.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
                            return Some(inner_t.to_owned());
                        }
                    }
                }
                self.infer_expr_type(inner)
            }
            Expr::Unary("-" | "^" | "&", inner, _) => self.infer_expr_type(inner),
            Expr::TypeAssert(_, ty_name, _) => {
                let mapped = go_any::map_short_type(ty_name);
                if mapped == "Any" {
                    None
                } else {
                    Some(mapped)
                }
            }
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
            Expr::Float(raw, _) => {
                let clean = raw.replace('_', "");
                if let Some(dec) = parse_go_hex_float(&clean) {
                    dec
                } else {
                    clean
                }
            }
            Expr::Str(s, _) => escape_slime_string(s),
            Expr::ByteStr(bs, line) => {
                let mut out = format!("{{ let mut _go_bs_{line}: Vec<u8> = Vec.with_capacity({}usize)", bs.len());
                for b in bs {
                    out.push_str(&format!("; _go_bs_{line}.push({b}u8)"));
                }
                out.push_str(&format!("; _go_bs_{line} }}"));
                out
            }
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
                if let Expr::Ident(n, _) = base.as_ref() {
                    let id = safe_ident(n);
                    if self.byte_arrays.contains(&id) && self.lookup_type(&id).is_none() {
                        let i = match self.infer_expr_type(idx) {
                            Some(ty) if is_int_type(&ty) && ty != "usize" => {
                                format!("({}).to_usize()", self.render_expr(idx, Some(&ty)))
                            }
                            _ => self.render_expr(idx, Some("usize")),
                        };
                        return format!("_go_array_{id}()[{i}]");
                    }
                }
                let bty = self.infer_expr_type(base);
                if let Some((k_ty, v_ty)) = bty.as_deref().and_then(|t| self.resolve_map_type(t)) {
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
                    let has_keys = elems.iter().any(|(k, _)| k.is_some());
                    let inner_ty = map_go_type(inner);
                    if has_keys {
                        let mut resolved: Vec<(usize, &Expr)> = Vec::with_capacity(elems.len());
                        let mut next_idx = 0usize;
                        let mut max_idx = 0usize;
                        let mut all_const = true;
                        for (key, expr) in elems {
                            let idx = if let Some(ke) = key {
                                if let Some(v) = self.eval_const_index(ke) {
                                    v
                                } else {
                                    all_const = false;
                                    next_idx
                                }
                            } else {
                                next_idx
                            };
                            resolved.push((idx, expr));
                            if idx + 1 > max_idx {
                                max_idx = idx + 1;
                            }
                            next_idx = idx + 1;
                        }
                        if all_const {
                            let target_len = match ty {
                                GoType::Array(len, _) if len != "..." => {
                                    len.parse::<usize>().unwrap_or(max_idx).max(max_idx)
                                }
                                _ => max_idx,
                            };
                            let zero = go_default_value(&inner_ty);
                            let idx_tmp = self.next_tmp("ki");
                            let mut out = format!(
                                "{{ let mut _go_values_{line}: Vec<{inner_ty}> = Vec.with_capacity({target_len}usize)\nfor {idx_tmp} in 0usize..{target_len}usize {{ _go_values_{line}.push({zero}) }}\n"
                            );
                            for (idx, expr) in resolved {
                                let value = self.render_expr(expr, Some(&inner_ty));
                                out.push_str(&format!("_go_values_{line}[{idx}usize] = {value}\n"));
                            }
                            out.push_str(&format!("_go_values_{line} }}"));
                            return out;
                        }
                        self.em.diag("M_GO_KEYED_ARRAY", *line, "explicit array indexes require sparse initialization");
                    } else if let GoType::Array(len, _) = ty {
                        if len != "..." && len.parse::<usize>().ok() != Some(elems.len()) {
                            self.em.diag("M_GO_ARRAY_LENGTH", *line, "fixed array length requires explicit zero initialization");
                        }
                    }
                    let mut out = format!("{{ let mut _go_values_{line}: Vec<{inner_ty}> = Vec.new()\n");
                    for (_, expr) in elems {
                        let value = self.render_expr(expr, Some(&inner_ty));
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
                let mut has_unsupported_sig = false;
                for p in params {
                    if matches!(p.ty, GoType::Chan(_) | GoType::Variadic(_)) {
                        has_unsupported_sig = true;
                    }
                    let pty = if go_any::is_empty_interface(&p.ty) && !self.file_uses_reflect {
                        self.uses_go_any = true;
                        "_GoAny".to_owned()
                    } else {
                        if matches!(p.ty, GoType::Interface(_)) {
                            has_unsupported_sig = true;
                        }
                        map_go_type(&p.ty)
                    };
                    let pname = safe_ident(&p.name);
                    closure_scope.insert(pname.clone(), pty.clone());
                    param_names.insert(pname.clone());
                    ps.push(format!("{pname}: {pty}"));
                }
                let mut lex_scopes = vec![param_names];
                let mut outer_locals = BTreeSet::new();
                for sc in &self.local_types {
                    outer_locals.extend(sc.keys().cloned());
                }
                let mutates_capture = writes_outer_capture(body, &mut lex_scopes, &outer_locals);
                let (ret_ty, closure_in_res, closure_ok_ty) = if is_error_pair(results) {
                    let ok = result_type(&results[0].ty);
                    (format!("Result<{ok}, str>"), true, ok)
                } else {
                    match results.as_slice() {
                        [] => ("()".to_owned(), false, "()".to_owned()),
                        [r] if matches!(&r.ty, GoType::Named(n) if n == "error") => {
                            let err_t = if self.raw_strings { "String" } else { "str" };
                            (format!("Result<(), {err_t}>"), true, "()".to_owned())
                        }
                        [r] => {
                            let rt = result_type(&r.ty);
                            (rt.clone(), false, rt)
                        }
                        rs => {
                            let tup = format!(
                                "({})",
                                rs.iter().map(|r| result_type(&r.ty)).collect::<Vec<_>>().join(", ")
                            );
                            (tup.clone(), false, tup)
                        }
                    }
                };
                let mut sub_scopes = self.local_types.clone();
                sub_scopes.push(closure_scope);
                let mut sub_closures = self.closure_ret_types.clone();
                sub_closures.push(BTreeMap::new());
                let mut sub = GoCtx {
                    pkg_name: self.pkg_name.clone(),
                    raw_strings: self.raw_strings,
                    byte_arrays: self.byte_arrays.clone(),
                    ro_globals: self.ro_globals.clone(),
                    prefixes: self.prefixes.clone(),
                    clock: false,
                    helpers: BTreeSet::new(),
                    current_results: results.iter().map(|r| result_type(&r.ty)).collect(),
                    em: PortEmitter::new(Vec::new(), 64),
                    local_imports: self.local_imports.clone(),
                    imported_sigs: self.imported_sigs.clone(),
                    loop_cbs: self.loop_cbs.clone(),
                    cur_type_params: self.cur_type_params.clone(),
                    standard: self.standard.clone(),
                    uses_lowercase: false,
                    imported_members: BTreeSet::new(),
                    local_types: sub_scopes,
                    closure_ret_types: sub_closures,
                    fn_ret_types: self.fn_ret_types.clone(),
                    fn_param_types: self.fn_param_types.clone(),
                    fn_nullable_params: self.fn_nullable_params.clone(),
                    method_nullable_params: self.method_nullable_params.clone(),
                    variadic_fns: self.variadic_fns.clone(),
                    in_result_fn: closure_in_res,
                    result_fns: self.result_fns.clone(),
                    method_result_fns: self.method_result_fns.clone(),
                    method_ret_types_multi: self.method_ret_types_multi.clone(),
                    cur_ret_ty: closure_ok_ty,
                    results: results.clone(),
                    cur_iota: 0,
                    in_test_file: self.in_test_file,
                    for_posts: Vec::new(),
                    struct_fields: self.struct_fields.clone(),
                    struct_fn_sigs: self.struct_fn_sigs.clone(),
                    local_fn_sigs: self.local_fn_sigs.clone(),
                    type_aliases: self.type_aliases.clone(),
                    known_types: self.known_types.clone(),
                    go_any_variants: self.go_any_variants.clone(),
                    uses_go_any: self.uses_go_any,
                    generic_types: self.generic_types.clone(),
                    concrete_traits: self.concrete_traits.clone(),
                    trait_method_sigs: self.trait_method_sigs.clone(),
                    method_ret_types: self.method_ret_types.clone(),
                    const_types: self.const_types.clone(),
                    recv_alias: self.recv_alias.clone(),
                    safe_ptrs: self.safe_ptrs.clone(),
                    nullable_ptrs: self.nullable_ptrs.clone(),
                    err_written: false,
                    err_var_name: None,
                    file_uses_reflect: self.file_uses_reflect,
                    tmp_id: self.tmp_id,
                };
                sub.emit_stmts(body);
                self.tmp_id = sub.tmp_id;
                self.uses_lowercase |= sub.uses_lowercase;
                self.clock |= sub.clock;
                self.helpers.extend(sub.helpers);
                self.imported_members.extend(sub.imported_members);
                self.go_any_variants.extend(sub.go_any_variants);
                self.uses_go_any |= sub.uses_go_any;
                self.em.uses_trusted |= sub.em.uses_trusted;
                self.em.capabilities.extend(sub.em.capabilities);
                for d in sub.em.diagnostics {
                    self.em.diag(&d.code, d.line, d.message);
                }
                self.em.obligations.extend(sub.em.obligations);
                // Inner diagnostics are already propagated above; only flag closure-specific issues here.
                if has_unsupported_sig || mutates_capture {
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
                    if let Expr::Ident(n, _) = inner.as_ref() {
                        let sn = safe_ident(n);
                        if self.nullable_ptrs.contains(&sn) {
                            return format!("{sn}.unwrap()");
                        }
                    }
                    let is_safe_val_ptr = matches!(
                        inner.as_ref(),
                        Expr::Ident(n, _) if self.safe_ptrs.contains(&safe_ident(n))
                    );
                    if !is_safe_val_ptr {
                        self.em
                            .diag("M_GO_DEREF", *line, "pointer dereference requires value/mut review");
                    }
                    self.render_expr(inner, expected_ty)
                }
                _ => self.render_expr(inner, expected_ty),
            },
            Expr::Binary(op, lhs, rhs, _) => self.render_binary(op, lhs, rhs, expected_ty),
            Expr::TypeAssert(inner, ty_name, line) => {
                self.emit_type_assert_expr(inner, ty_name, *line)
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
        if let (Expr::TypeArg(GoType::Slice(inner), _), [arg]) = (callee, args) {
            if matches!(inner.as_ref(), GoType::Named(n) if n == "byte" || n == "uint8") {
                self.helpers.insert(buffers::COPY);
                return format!("_go_copy_bytes({})", self.arg_bytes(arg));
            }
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
                    let k_ty = self.infer_expr_type(&args[0]).and_then(|t| self.resolve_map_type(&t).map(|(k, _)| k));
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
            let mut ptypes = self
                .fn_param_types
                .get(&callee_key)
                .cloned()
                .unwrap_or_default();
            if ptypes.is_empty() {
                if let Some(fty) = local.as_deref().filter(|t| t.starts_with("fn(")) {
                    ptypes = parse_fn_param_types(fty);
                }
            }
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
            let null_flags = self.fn_nullable_params.get(&callee_key).cloned();
            let rendered: Vec<String> = args
                .iter()
                .enumerate()
                .skip(skip_test)
                .map(|(i, a)| {
                    let exp = ptypes.get(i).map(String::as_str);
                    let aty = self.infer_expr_type(a);
                    let mut val = self.render_expr(a, exp);
                    if null_flags.as_ref().and_then(|fs| fs.get(i)).copied().unwrap_or(false)
                        && !matches!(a, Expr::Ident(n, _) if n == "nil")
                        && !aty.as_deref().is_some_and(|t| t.starts_with("Option<"))
                    {
                        val = format!("Some({val})");
                    } else if let Some(et) = exp {
                        if aty.as_deref() == Some("usize") && is_int_type(et) && et != "usize" {
                            val = format!("({val}).to_{et}()");
                        } else if et.starts_with("Vec<")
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
        let m_null_flags = if let Expr::Selector(base, meth, _) = callee {
            let mkey = safe_ident(meth);
            self.resolve_receiver_type(base).and_then(|bty| {
                self.embedded_types(&bty)
                    .into_iter()
                    .find_map(|cur| self.method_nullable_params.get(&(cur, mkey.clone())).cloned())
            })
        } else {
            None
        };
        let rendered: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let aty = self.infer_expr_type(a);
                let mut val = self.render_expr(a, None);
                if m_null_flags.as_ref().and_then(|fs| fs.get(i)).copied().unwrap_or(false)
                    && !matches!(a, Expr::Ident(n, _) if n == "nil")
                    && !aty.as_deref().is_some_and(|t| t.starts_with("Option<"))
                {
                    val = format!("Some({val})");
                }
                val
            })
            .collect();
        format!("{c}({})", rendered.join(", "))
    }
}

fn is_copy_slime_ty(t: &str) -> bool {
    !(t == "str"
        || t == "String"
        || t == "Any"
        || t == "_GoAny"
        || t == "_GoString"
        || t.starts_with("Vec<")
        || t.starts_with("Map<")
        || t.starts_with("Chan<")
        || t.starts_with("fn("))
}

fn parse_fn_param_types(fty: &str) -> Vec<String> {
    let Some(rest) = fty.strip_prefix("fn(") else { return Vec::new() };
    let mut depth = 0usize;
    let mut end = None;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' if depth == 0 => {
                end = Some(i);
                break;
            }
            ')' | '>' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let Some(end) = end else { return Vec::new() };
    let inner = rest[..end].trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    depth = 0;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(inner[start..i].trim().to_owned());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(inner[start..].trim().to_owned());
    out
}

fn parse_go_hex_float(s: &str) -> Option<String> {
    let rest = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    let (mant_str, exp_str) = rest.split_once(['p', 'P'])?;
    let (int_part, frac_part) = mant_str.split_once('.').unwrap_or((mant_str, ""));
    let mut mant: f64 = 0.0;
    for b in int_part.bytes() {
        let d = (b as char).to_digit(16)? as f64;
        mant = mant * 16.0 + d;
    }
    let mut scale = 1.0_f64;
    for b in frac_part.bytes() {
        scale /= 16.0;
        let d = (b as char).to_digit(16)? as f64;
        mant += d * scale;
    }
    let exp: i32 = exp_str.parse().ok()?;
    let val = mant * 2.0_f64.powi(exp);
    let fmt = format!("{val}");
    Some(if fmt.contains('.') || fmt.contains('e') || fmt.contains('E') {
        fmt
    } else {
        format!("{fmt}.0")
    })
}

fn infer_simple_var_type(e: &Expr) -> Option<String> {
    match e {
        Expr::CompositeLit { ty: ct, .. } => Some(map_go_type(ct)),
        Expr::Unary("&", inner, _) => infer_simple_var_type(inner),
        Expr::Call(c, args, _) => match (c.as_ref(), args.as_slice()) {
            (Expr::Ident(n, _), [Expr::TypeArg(mt, _), ..]) if n == "make" => {
                Some(map_go_type(mt))
            }
            _ => None,
        },
        Expr::Float(..) => Some("f64".to_owned()),
        Expr::Str(..) => Some("str".to_owned()),
        Expr::ByteStr(..) => Some("Vec<u8>".to_owned()),
        Expr::Ident(n, _) if matches!(n.as_str(), "true" | "false") => Some("bool".to_owned()),
        _ => None,
    }
}

fn extract_fn_sig(
    ty: &GoType,
    aliases: &BTreeMap<String, GoType>,
) -> Option<FnSig> {
    let mut cur = ty;
    for _ in 0..8 {
        match cur {
            GoType::Func(_, results) => {
                let res_fields: Vec<crate::go::ast::Field> = results
                    .iter()
                    .cloned()
                    .map(|t| crate::go::ast::Field { name: String::new(), ty: t })
                    .collect();
                let err_pair = is_error_pair(&res_fields)
                    .then(|| (result_type(&results[0]), "str".to_owned()));
                let rlist = if err_pair.is_some() {
                    vec![format!("Result<{}, str>", result_type(&results[0]))]
                } else {
                    results.iter().map(result_type).collect()
                };
                return Some((rlist, err_pair));
            }
            GoType::Named(n) => {
                let key = safe_ident(n.rsplit('.').next().unwrap_or(n));
                cur = aliases.get(&key)?;
            }
            _ => return None,
        }
    }
    None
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
    if let Some(esc) = raw.strip_prefix('\\') {
        return match esc {
            "a" => 7,
            "b" => 8,
            "f" => 12,
            "n" => 10,
            "r" => 13,
            "t" => 9,
            "v" => 11,
            "\\" => b'\\' as u32,
            "'" => b'\'' as u32,
            "\"" => b'"' as u32,
            s if s.starts_with('x') || s.starts_with('u') || s.starts_with('U') => {
                u32::from_str_radix(&s[1..], 16).unwrap_or(0)
            }
            s if s.bytes().all(|b| matches!(b, b'0'..=b'7')) && !s.is_empty() => {
                u32::from_str_radix(s, 8).unwrap_or(0)
            }
            s => s.chars().next().map(|c| c as u32).unwrap_or(0),
        };
    }
    raw.chars().next().map(|c| c as u32).unwrap_or(0)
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

fn writes_outer_capture(
    stmts: &[Stmt],
    scopes: &mut Vec<BTreeSet<String>>,
    outer_locals: &BTreeSet<String>,
) -> bool {
    let is_local = |scopes: &[BTreeSet<String>], name: &str| {
        scopes.iter().any(|scope| scope.contains(name))
    };
    let is_mut_outer = |scopes: &[BTreeSet<String>], name: &str| {
        !is_local(scopes, name) && outer_locals.contains(name)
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
                        if is_mut_outer(scopes, &safe_ident(&root)) {
                            return true;
                        }
                    }
                }
            }
            Stmt::IncDec(e, _, _) => {
                if let Some(root) = go_root_ident(e) {
                    if is_mut_outer(scopes, &safe_ident(&root)) {
                        return true;
                    }
                }
            }
            Stmt::If { init, then_body, else_body, .. } => {
                scopes.push(BTreeSet::new());
                let mut hit = false;
                if let Some(i) = init {
                    hit |= writes_outer_capture(std::slice::from_ref(i.as_ref()), scopes, outer_locals);
                }
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(then_body, scopes, outer_locals);
                scopes.pop();
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(else_body, scopes, outer_locals);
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
                    hit |= writes_outer_capture(std::slice::from_ref(i.as_ref()), scopes, outer_locals);
                }
                scopes.push(BTreeSet::new());
                hit |= writes_outer_capture(body, scopes, outer_locals);
                if let Some(p) = post {
                    hit |= writes_outer_capture(std::slice::from_ref(p.as_ref()), scopes, outer_locals);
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
                let hit = writes_outer_capture(body, scopes, outer_locals);
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::Block(body, _) => {
                scopes.push(BTreeSet::new());
                let hit = writes_outer_capture(body, scopes, outer_locals);
                scopes.pop();
                if hit {
                    return true;
                }
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    scopes.push(BTreeSet::new());
                    let hit = writes_outer_capture(&c.body, scopes, outer_locals);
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
