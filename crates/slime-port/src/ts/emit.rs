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
    /// Active resolved non-struct type aliases (e.g., `QueryObject -> Map<String, ...>`).
    type_alias_map: BTreeMap<String, String>,
    /// Functions in this file lowered to `Result<T, String>` from synchronous `throw new *Error(...)`.
    fn_result_fns: BTreeSet<String>,
    /// True while emitting a `Result<T, String>` lowered function body.
    in_result_fn: bool,
    /// True while emitting inside an arrow/function expression.
    in_arrow: bool,
    /// True while emitting inside an `async` function body.
    in_async_fn: bool,
    /// Active `try` loop error binding when lowering synchronous `try`/`catch`.
    try_err_var: Option<String>,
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
        plan: plan.clone(),
        scope: checked::Scope::default(),
        em: PortEmitter::new(comments, capacity_hint),
        local_types: vec![BTreeMap::new()],
        fn_ret_types: plan.imported_shapes.fn_ret_types.clone(),
        fn_param_types: BTreeMap::new(),
        fn_mut_params: BTreeMap::new(),
        fn_defaults: BTreeMap::new(),
        fn_rest_idx: BTreeMap::new(),
        class_defs: BTreeMap::new(),
        struct_shapes: plan.imported_shapes.struct_shapes.clone(),
        struct_type_params: plan.imported_shapes.struct_type_params.clone(),
        class_getters: BTreeMap::new(),
        method_ret_types: BTreeMap::new(),
        union_defs: plan.imported_shapes.union_defs.clone(),
        narrowed_union: BTreeMap::new(),
        mut_locals: BTreeSet::new(),
        cur_ret_ty: "()".to_owned(),
        type_alias_map: BTreeMap::new(),
        fn_result_fns: BTreeSet::new(),
        in_result_fn: false,
        in_arrow: false,
        in_async_fn: false,
        try_err_var: None,
        for_steps: Vec::new(),
        in_test_file: is_test_file,
        in_ctor: false,
        math_tmp_id: 0,
    };
    let mut local_aliases = plan.imported_shapes.type_aliases.clone();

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
                            (safe_ident(fk), if *opt && !m.starts_with("Option<") { format!("Option<{m}>") } else { m })
                        })
                        .collect(),
                );
            }
            Item::TypeAlias { name, rhs, union_variants, union_tag, .. } => {
                let sname = safe_ident(name);
                local_aliases.insert(sname.clone(), rhs.clone());
                if !union_variants.is_empty() {
                    ctx.union_defs.insert(
                        sname,
                        (
                            union_tag.clone().unwrap_or_else(|| "kind".to_owned()),
                            union_variants.clone(),
                        ),
                    );
                }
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
    // Resolve `type Alias = Omit<Base<...>, "k">` / `Pick<Base, "k">` / `Partial<Base>` / `Required<Base>`
    // against known `struct_shapes` so cross-file config structs (e.g. valibot `GlobalConfig`) keep full field typing.
    for _ in 0..3 {
        let mut added = false;
        let snapshot: Vec<(String, String)> = local_aliases.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for (alias, rhs) in snapshot {
            if ctx.struct_shapes.contains_key(&alias) {
                continue;
            }
            let rt = rhs.trim();
            if let Some(inner) = rt.strip_prefix("Omit<").and_then(|s| s.strip_suffix('>')) {
                let parts = split_top_level_commas(inner);
                if parts.len() == 2 {
                    let bm = map_ts_type(parts[0]);
                    let b = base_type_name(&bm);
                    if let Some(shape) = ctx.struct_shapes.get(b).cloned() {
                        let drop_keys: BTreeSet<String> = parts[1]
                            .split('|')
                            .map(|p| safe_ident(p.trim().trim_matches(|c| c == '"' || c == '\'')))
                            .collect();
                        let filtered = shape.into_iter().filter(|(k, _)| !drop_keys.contains(k)).collect();
                        ctx.struct_shapes.insert(alias, filtered);
                        added = true;
                    }
                }
            } else if let Some(inner) = rt.strip_prefix("Pick<").and_then(|s| s.strip_suffix('>')) {
                let parts = split_top_level_commas(inner);
                if parts.len() == 2 {
                    let bm = map_ts_type(parts[0]);
                    let b = base_type_name(&bm);
                    if let Some(shape) = ctx.struct_shapes.get(b).cloned() {
                        let keep_keys: BTreeSet<String> = parts[1]
                            .split('|')
                            .map(|p| safe_ident(p.trim().trim_matches(|c| c == '"' || c == '\'')))
                            .collect();
                        let filtered = shape.into_iter().filter(|(k, _)| keep_keys.contains(k)).collect();
                        ctx.struct_shapes.insert(alias, filtered);
                        added = true;
                    }
                }
            } else if let Some(body) = rt.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                if !body.contains('{') && !body.contains('}') {
                    let mut fields = Vec::new();
                    for part in body.split([';', ',']) {
                        let m = part.trim().trim_start_matches("readonly ").trim();
                        if let Some((raw_k, raw_v)) = m.split_once(':') {
                            let k = raw_k.trim();
                            let opt = k.ends_with('?');
                            let fk = k.trim_end_matches('?').trim();
                            if !fk.is_empty() && fk.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') {
                                let mapped = map_ts_field_type(raw_v.trim());
                                fields.push((safe_ident(fk), if opt && !mapped.starts_with("Option<") { format!("Option<{mapped}>") } else { mapped }));
                            }
                        }
                    }
                    if !fields.is_empty() {
                        ctx.struct_shapes.insert(alias, fields);
                        added = true;
                    }
                }
            } else {
                let bm = map_ts_type(rt);
                let b = base_type_name(&bm);
                if let Some(shape) = ctx.struct_shapes.get(b).cloned() {
                    ctx.struct_shapes.insert(alias, shape);
                    added = true;
                } else if bm.starts_with("Map<") || bm.starts_with("Vec<") || bm.starts_with("Set<") {
                    if let std::collections::btree_map::Entry::Vacant(e) = ctx.type_alias_map.entry(alias) {
                        e.insert(bm);
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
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
            if fn_can_lower_throws_to_result(&m) {
                ctx.fn_result_fns.insert(format!("{sname}.{mname}"));
            }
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
        match item {
            Item::Fn(f) if !f.signature => {
                let fname = safe_ident(&f.name);
                let ret = if f.ret_ty.as_deref().map(map_ts_type).as_deref() == Some("str")
                    && returns_template(&f.body)
                {
                    "String".to_owned()
                } else if f.ret_ty.is_none() && returns_bool_expr(&f.body) {
                    "bool".to_owned()
                } else {
                    f.ret_ty
                        .as_deref()
                        .map(map_ts_type)
                        .unwrap_or_else(|| "()".to_owned())
                };
                ctx.fn_ret_types.insert(fname.clone(), ret);
                if !ctx.plan.is_checked_fn(&f.name) && fn_can_lower_throws_to_result(f) {
                    ctx.fn_result_fns.insert(fname.clone());
                }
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
                                .or_else(|| p.default.as_ref().and_then(|d| ctx.infer_type(d)))
                                .unwrap_or_else(|| "f64".to_owned())
                        })
                        .collect(),
                );
            }
            Item::Stmt(Stmt::Var { is_const, name, ty, init, .. })
            | Item::ExportBinding(Stmt::Var { is_const, name, ty, init, .. }) => {
                if let Some(mapped) = ty
                    .as_deref()
                    .map(map_ts_type)
                    .or_else(|| init.as_ref().and_then(|e| ctx.infer_type(e)))
                {
                    if mapped != "Any" {
                        let bound = if !*is_const && init.is_none() && !mapped.starts_with("Option<") {
                            format!("Option<{mapped}>")
                        } else {
                            mapped
                        };
                        ctx.bind_local(&safe_ident(name), bound);
                    }
                }
            }
            _ => {}
        }
    }
    // Transitively mark synchronous functions that directly call a Result-converted callee.
    loop {
        let mut added = false;
        for item in &file.items {
            let Item::Fn(f) = item else { continue };
            if f.signature || f.is_async || ctx.plan.is_checked_fn(&f.name) || ts_type_is_dynamic(f.ret_ty.as_deref()) {
                continue;
            }
            let fname = safe_ident(&f.name);
            if ctx.fn_result_fns.contains(&fname) {
                continue;
            }
            if stmts_call_any_direct(&f.body, &ctx.fn_result_fns) {
                ctx.fn_result_fns.insert(fname);
                added = true;
            }
        }
        if !added {
            break;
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

    if !ctx.plan.signatures.is_empty() || !ctx.plan.checked_fns.is_empty() {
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

pub(super) fn map_ts_field_type_pub(raw: &str) -> String {
    map_ts_field_type(raw)
}

pub(super) fn map_ts_type_pub(raw: &str) -> String {
    map_ts_type(raw)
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
        // Find matching closing `)` for the leading `(` so `((a: T) => U) | undefined`
        // strips `| undefined` instead of splitting at the inner `)=>`.
        let mut depth = 1usize;
        let mut close_idx = None;
        for (i, ch) in rest.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close_idx = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(ci) = close_idx {
            let after = rest[ci + 1..].trim_start();
            if let Some(ret_s) = after.strip_prefix("=>") {
                let params_s = &rest[..ci];
                let ps: Vec<String> = split_top_level_commas(params_s)
                    .into_iter()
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
            if let Some(union_parts) = split_top_level_union(t) {
                let non_null: Vec<&str> = union_parts
                    .iter()
                    .copied()
                    .filter(|p| !matches!(*p, "null" | "undefined"))
                    .collect();
                if non_null.len() == 1 && union_parts.len() > 1 {
                    let inner = non_null[0].trim();
                    let unwrapped = strip_outer_parens(inner);
                    return format!("Option<{}>", map_ts_type(unwrapped));
                }
            }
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
    if let Some(inner) = t.strip_prefix("Record<").and_then(|s| s.strip_suffix('>')) {
        let parts = split_top_level_commas(inner);
        if parts.len() == 2 {
            return format!(
                "Map<{}, {}>",
                map_ts_field_type(parts[0]),
                map_ts_field_type(parts[1])
            );
        }
    }
    for wrap in ["Readonly<", "Partial<", "Required<", "NonNullable<"] {
        if let Some(inner) = t.strip_prefix(wrap).and_then(|s| s.strip_suffix('>')) {
            return map_ts_type(inner);
        }
    }
    if t.contains('|') && !t.contains('<') && !t.contains('(') {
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
                    let args: Vec<String> = split_top_level_commas(inner)
                        .into_iter()
                        .map(map_ts_field_type)
                        .collect();
                    return format!("{}<{}>", safe_ident(head), args.join(", "));
                }
            }
            safe_ident(other)
        }
    }
}

fn base_type_name(ty: &str) -> &str {
    ty.split('<').next().unwrap_or(ty).trim()
}

fn strip_outer_parens(s: &str) -> &str {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        let mut d = 0usize;
        for (i, ch) in t.char_indices() {
            match ch {
                '(' => d += 1,
                ')' => {
                    d -= 1;
                    if d == 0 {
                        return if i + 1 == t.len() { inner.trim() } else { t };
                    }
                }
                _ => {}
            }
        }
    }
    t
}

fn split_top_level_union(s: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '|' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(s[start..].trim());
    Some(parts)
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            ',' if angle == 0 && paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn ts_type_has_tok(raw: Option<&str>, target: &str) -> bool {
    raw.is_some_and(|t| {
        t.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| tok == target)
    })
}

fn ts_type_is_dynamic(raw: Option<&str>) -> bool {
    ts_type_has_tok(raw, "any") || ts_type_has_tok(raw, "unknown")
}

fn ts_type_is_any(raw: Option<&str>) -> bool {
    ts_type_has_tok(raw, "any")
}

fn replace_unknown_tok(raw: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let tok: String = chars[start..i].iter().collect();
            if tok == "unknown" {
                out.push_str(replacement);
            } else {
                out.push_str(&tok);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn is_wrapped_unknown(raw: &str) -> bool {
    let t = raw.trim();
    t != "unknown"
        && ts_type_has_tok(Some(t), "unknown")
        && !ts_type_has_tok(Some(t), "any")
        && !ts_type_has_tok(Some(t), "Promise")
        && (t.contains('<') || t.ends_with("[]"))
}

fn is_error_throw(expr: &Expr) -> bool {
    let is_err_ctor = |c: &Expr| {
        matches!(
            c,
            Expr::Ident(id, _)
                if matches!(id.as_str(), "Error" | "TypeError" | "RangeError" | "URIError" | "SyntaxError")
        )
    };
    match expr {
        Expr::New(class, _, args, _) => is_err_ctor(class) && args.len() <= 1,
        Expr::Call(class, args, false, _) => is_err_ctor(class) && args.len() <= 1,
        _ => false,
    }
}

fn scan_direct_throws(stmts: &[Stmt], in_loop: bool) -> (usize, bool, bool) {
    let mut count = 0usize;
    let mut all_err = true;
    let mut any_in_loop = false;
    for s in stmts {
        match s {
            Stmt::Throw(e, _) => {
                count += 1;
                if !is_error_throw(e) {
                    all_err = false;
                }
                if in_loop {
                    any_in_loop = true;
                }
            }
            Stmt::Block(ss, _) | Stmt::Decls(ss) => {
                let (c, ok, lp) = scan_direct_throws(ss, in_loop);
                count += c;
                all_err &= ok;
                any_in_loop |= lp;
            }
            Stmt::If { then_s, else_s, .. } => {
                let (c1, ok1, lp1) = scan_direct_throws(std::slice::from_ref(then_s.as_ref()), in_loop);
                count += c1;
                all_err &= ok1;
                any_in_loop |= lp1;
                if let Some(el) = else_s {
                    let (c2, ok2, lp2) = scan_direct_throws(std::slice::from_ref(el.as_ref()), in_loop);
                    count += c2;
                    all_err &= ok2;
                    any_in_loop |= lp2;
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::ForEach { body, .. } => {
                let (c, ok, lp) = scan_direct_throws(std::slice::from_ref(body.as_ref()), true);
                count += c;
                all_err &= ok;
                any_in_loop |= lp;
            }
            Stmt::For { body, .. } => {
                let (c, ok, lp) = scan_direct_throws(std::slice::from_ref(body.as_ref()), true);
                count += c;
                all_err &= ok;
                any_in_loop |= lp;
            }
            Stmt::Switch { cases, .. } => {
                for cs in cases {
                    let (c, ok, lp) = scan_direct_throws(&cs.body, in_loop);
                    count += c;
                    all_err &= ok;
                    any_in_loop |= lp;
                }
            }
            // Do not cross nested `try` blocks or nested arrows.
            Stmt::Try { .. } => {}
            _ => {}
        }
    }
    (count, all_err, any_in_loop)
}

fn fn_can_lower_throws_to_result(f: &FnDecl) -> bool {
    if f.is_async || f.signature || ts_type_is_dynamic(f.ret_ty.as_deref()) {
        return false;
    }
    let (count, all_err, _) = scan_direct_throws(&f.body, false);
    count > 0 && all_err
}

fn stmt_has_return(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(..) => true,
        Stmt::Block(ss, _) | Stmt::Decls(ss) => stmt_has_return(ss),
        Stmt::If { then_s, else_s, .. } => {
            stmt_has_return(std::slice::from_ref(then_s.as_ref()))
                || else_s
                    .as_deref()
                    .is_some_and(|e| stmt_has_return(std::slice::from_ref(e)))
        }
        Stmt::While { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::For { body, .. }
        | Stmt::ForEach { body, .. } => stmt_has_return(std::slice::from_ref(body.as_ref())),
        Stmt::Switch { cases, .. } => cases.iter().any(|c| stmt_has_return(&c.body)),
        Stmt::Try { try_body, catch_body, finally_body, .. } => {
            stmt_has_return(try_body) || stmt_has_return(catch_body) || stmt_has_return(finally_body)
        }
        _ => false,
    })
}

fn stmt_has_continue(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Continue(_) => true,
        Stmt::Block(ss, _) | Stmt::Decls(ss) => stmt_has_continue(ss),
        Stmt::If { then_s, else_s, .. } => {
            stmt_has_continue(std::slice::from_ref(then_s.as_ref()))
                || else_s
                    .as_deref()
                    .is_some_and(|e| stmt_has_continue(std::slice::from_ref(e)))
        }
        Stmt::Switch { cases, .. } => cases.iter().any(|c| stmt_has_continue(&c.body)),
        _ => false,
    })
}

fn stmt_terminates(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return(..) | Stmt::Throw(..) => true,
        Stmt::Block(ss, _) => ss.last().is_some_and(stmt_terminates),
        Stmt::If { then_s, else_s: Some(el), .. } => stmt_terminates(then_s) && stmt_terminates(el),
        _ => false,
    }
}

fn expr_uses_dynamic_ops(stmts: &[Stmt], name: &str) -> bool {
    fn in_expr(e: &Expr, name: &str) -> bool {
        match e {
            Expr::Call(callee, args, _, _) => {
                matches!(callee.as_ref(), Expr::Ident(n, _) if n == name)
                    || in_expr(callee, name)
                    || args.iter().any(|a| in_expr(a, name))
            }
            Expr::Member { base, .. } => {
                matches!(base.as_ref(), Expr::Ident(n, _) if n == name) || in_expr(base, name)
            }
            Expr::Index(base, idx, _, _) => {
                matches!(base.as_ref(), Expr::Ident(n, _) if n == name)
                    || in_expr(base, name)
                    || in_expr(idx, name)
            }
            Expr::Binary(op, l, r, _) => {
                if *op == "=" && matches!(l.as_ref(), Expr::Member { base, .. } | Expr::Index(base, _, _, _) if matches!(base.as_ref(), Expr::Ident(n, _) if n == name)) {
                    return true;
                }
                in_expr(l, name) || in_expr(r, name)
            }
            Expr::Unary(op, inner, _) => {
                (*op == "typeof" && matches!(inner.as_ref(), Expr::Ident(n, _) if n == name))
                    || in_expr(inner, name)
            }
            Expr::Postfix(_, inner, _) | Expr::As(inner, _, _) => in_expr(inner, name),
            Expr::Ternary(c, t, f, _) => in_expr(c, name) || in_expr(t, name) || in_expr(f, name),
            Expr::Array(es, _) => es.iter().any(|x| in_expr(x, name)),
            Expr::Object(ps, _) => ps.iter().any(|(_, x)| in_expr(x, name)),
            Expr::New(c, _, args, _) => in_expr(c, name) || args.iter().any(|a| in_expr(a, name)),
            Expr::Arrow { body, .. } => expr_uses_dynamic_ops(body, name),
            _ => false,
        }
    }
    stmts.iter().any(|s| match s {
        Stmt::Block(ss, _) | Stmt::Decls(ss) => expr_uses_dynamic_ops(ss, name),
        Stmt::Var { init: Some(e), .. }
        | Stmt::ObjectBinding(_, e, _)
        | Stmt::ArrayBinding(_, e, _)
        | Stmt::Return(Some(e), _)
        | Stmt::Throw(e, _)
        | Stmt::Expr(e, _) => in_expr(e, name),
        Stmt::If { cond, then_s, else_s, .. } => {
            in_expr(cond, name)
                || expr_uses_dynamic_ops(std::slice::from_ref(then_s.as_ref()), name)
                || else_s.as_deref().is_some_and(|e| expr_uses_dynamic_ops(std::slice::from_ref(e), name))
        }
        Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
            in_expr(cond, name) || expr_uses_dynamic_ops(std::slice::from_ref(body.as_ref()), name)
        }
        Stmt::For { init, cond, step, body, .. } => {
            init.as_deref().is_some_and(|i| expr_uses_dynamic_ops(std::slice::from_ref(i), name))
                || cond.as_ref().is_some_and(|c| in_expr(c, name))
                || step.as_ref().is_some_and(|st| in_expr(st, name))
                || expr_uses_dynamic_ops(std::slice::from_ref(body.as_ref()), name)
        }
        Stmt::ForEach { iter, body, .. } => {
            in_expr(iter, name) || expr_uses_dynamic_ops(std::slice::from_ref(body.as_ref()), name)
        }
        Stmt::Switch { expr, cases, .. } => {
            in_expr(expr, name)
                || cases.iter().any(|c| {
                    c.expr.as_ref().is_some_and(|e| in_expr(e, name))
                        || expr_uses_dynamic_ops(&c.body, name)
                })
        }
        Stmt::Try { try_body, catch_body, finally_body, .. } => {
            expr_uses_dynamic_ops(try_body, name)
                || expr_uses_dynamic_ops(catch_body, name)
                || expr_uses_dynamic_ops(finally_body, name)
        }
        _ => false,
    })
}

fn static_typeof(ty: &str, struct_shapes: &BTreeMap<String, Vec<(String, String)>>, union_defs: &BTreeMap<String, UnionDef>) -> Option<&'static str> {
    match ty {
        "f64" | "f32" | "i64" | "i32" | "u64" | "u32" | "usize" | "isize" => Some("number"),
        "str" | "String" => Some("string"),
        "bool" => Some("boolean"),
        "()" => Some("undefined"),
        t if t.starts_with("fn(") => Some("function"),
        t if t.starts_with("Vec<")
            || t.starts_with("Map<")
            || t.starts_with("Set<")
            || struct_shapes.contains_key(t)
            || union_defs.contains_key(t) =>
        {
            Some("object")
        }
        _ => None,
    }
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
                        let mapped = if *opt && !base.starts_with("Option<") { format!("Option<{base}>") } else { base };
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
                if !self.plan.checked_fns.is_empty() && union_variants.is_empty() && !ts_type_is_dynamic(Some(rhs)) {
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
            Item::Fn(f) if self.plan.is_checked_fn(&f.name) => self.checked_fn(f),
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
        let Stmt::Expr(Expr::Call(callee, args, _, _), line) = stmt else { return false };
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
        let mapped_ret_raw = f.ret_ty.as_deref();
        let mut extra_tparams: Vec<String> = Vec::new();
        let mut next_u = 0usize;
        let mut lifted_ret_ty: Option<String> = None;
        let mut lifted_param_tys: Vec<Option<String>> = Vec::with_capacity(f.params.len());
        let fn_has_any = ts_type_is_any(mapped_ret_raw)
            || f.params.iter().any(|p| ts_type_is_any(p.ty.as_deref()));
        let can_lift_unknown = !f.is_async && !fn_has_any;
        if can_lift_unknown {
            if let Some(rt) = mapped_ret_raw {
                if is_wrapped_unknown(rt) {
                    let tp = format!("_TsU{next_u}");
                    next_u += 1;
                    extra_tparams.push(tp.clone());
                    lifted_ret_ty = Some(replace_unknown_tok(rt, &tp));
                }
            }
            for p in &f.params {
                let Some(pty) = p.ty.as_deref() else {
                    lifted_param_tys.push(None);
                    continue;
                };
                if is_wrapped_unknown(pty) {
                    let tp = format!("_TsU{next_u}");
                    next_u += 1;
                    extra_tparams.push(tp.clone());
                    lifted_param_tys.push(Some(replace_unknown_tok(pty, &tp)));
                } else if pty.trim() == "unknown" && !expr_uses_dynamic_ops(&f.body, &p.name) {
                    let tp = format!("_TsU{next_u}");
                    next_u += 1;
                    extra_tparams.push(tp.clone());
                    lifted_param_tys.push(Some(tp));
                } else {
                    lifted_param_tys.push(None);
                }
            }
        }
        let eff_ret_raw = lifted_ret_ty.as_deref().or(mapped_ret_raw);
        let mapped_ret = eff_ret_raw
            .map(map_ts_type)
            .unwrap_or_else(|| "()".to_owned());
        let ret_ty = if mapped_ret == "str" && returns_template(&f.body) {
            "String".to_owned()
        } else if eff_ret_raw.is_none() && returns_bool_expr(&f.body) {
            "bool".to_owned()
        } else {
            mapped_ret
        };
        if ts_type_is_dynamic(eff_ret_raw) {
            self.em
                .diag("M_TS_ANY", f.line, format!("function `{fname}` returns `any`/`unknown`"));
        }
        let result_key = match self_ty {
            Some(st) => format!("{st}.{fname}"),
            None => fname.clone(),
        };
        let is_result_fn = self.fn_result_fns.contains(&result_key);
        if is_result_fn {
            self.em.result_conversions += 1;
        }
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, ret_ty.clone());
        let prev_result = std::mem::replace(&mut self.in_result_fn, is_result_fn);
        let prev_arrow = std::mem::replace(&mut self.in_arrow, false);
        let prev_async = std::mem::replace(&mut self.in_async_fn, f.is_async);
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
        for (pi, p) in f.params.iter().enumerate() {
            let eff_pty = lifted_param_tys.get(pi).and_then(Option::as_deref).or(p.ty.as_deref());
            if ts_type_is_dynamic(eff_pty) {
                self.em
                    .diag("M_TS_ANY", f.line, format!("parameter `{}` uses `any`/`unknown`", p.name));
            }
            let pname = safe_ident(&p.name);
            let mapped = eff_pty
                .map(map_ts_type)
                .or_else(|| p.default.as_ref().and_then(|d| self.infer_type(d)))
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
        let mut all_tparams = f.type_params.clone();
        all_tparams.extend(extra_tparams);
        let tparams = lower::format_ts_type_params(&all_tparams);
        let ret_clause = if is_result_fn {
            format!(" -> Result<{ret_ty}, String>")
        } else if ret_ty == "()" {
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
        if is_result_fn && ret_ty == "()" && !f.body.last().is_some_and(stmt_terminates) {
            self.em.writeln("Ok(())");
        }
        self.local_types.pop();
        self.mut_locals = prev_mut;
        self.cur_ret_ty = prev_ret;
        self.in_result_fn = prev_result;
        self.in_arrow = prev_arrow;
        self.in_async_fn = prev_async;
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
                if let Expr::Object(props, _) = source {
                    let has_spread = props.iter().any(|(k, _)| k == "...");
                    let all_known = !has_spread
                        && fields.iter().all(|(name, _)| props.iter().any(|(k, _)| k == name));
                    if all_known {
                        for (name, default) in fields {
                            let sname = safe_ident(name);
                            let prop_val = &props.iter().find(|(k, _)| k == name).expect("checked").1;
                            let v = self.render_expr(prop_val, None);
                            let val = if let Some(def) = default {
                                let d = self.render_expr(def, None);
                                format!("match {v} {{ Some(_ts_dv) => _ts_dv, None => {d} }}")
                            } else {
                                v
                            };
                            if let Some(fty) = self.infer_type(prop_val) {
                                self.bind_local(&sname, fty);
                            }
                            self.em.writeln(&format!("let {sname} = {val}"));
                        }
                        return;
                    }
                }
                if let Some(ref st) = src_ty {
                    if (matches!(st.as_str(), "str" | "String")
                        || st.starts_with("Vec<")
                        || st.starts_with("Map<")
                        || st.starts_with("Set<"))
                        && fields.iter().all(|(name, _)| matches!(name.as_str(), "length" | "size"))
                    {
                        let s = self.render_expr(source, None);
                        for (name, _) in fields {
                            let sname = safe_ident(name);
                            self.bind_local(&sname, "f64".to_owned());
                            self.em.writeln(&format!("let {sname} = {s}.len().to_f64()"));
                        }
                        return;
                    }
                }
                if let Some(shape) = src_ty.as_deref().and_then(|t| self.struct_shapes.get(base_type_name(t))).cloned() {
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
                    let has_rest = names.iter().any(|(_, r)| *r);
                    if !has_rest && elems.len() >= names.len() {
                        for (i, (nm, _)) in names.iter().enumerate() {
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
                if let Some(src_ty) = self.infer_type(source) {
                    if let Some(elem_ty) = src_ty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')).map(str::to_owned) {
                        let tmp = self.next_tmp("ad");
                        let s = self.render_expr(source, None);
                        self.em.writeln(&format!("let {tmp} = {s}"));
                        for (i, (nm, is_rest)) in names.iter().enumerate() {
                            if let Some(raw) = nm {
                                let sname = safe_ident(raw);
                                if *is_rest {
                                    let rtmp = self.next_tmp("rst");
                                    let ri = self.next_tmp("ri");
                                    self.bind_local(&sname, format!("Vec<{elem_ty}>"));
                                    self.em.writeln(&format!(
                                        "let {sname} = {{ let mut {rtmp}: Vec<{elem_ty}> = Vec.new(); for {ri} in {i}usize..{tmp}.len() {{ {rtmp}.push({tmp}[{ri}]) }}; {rtmp} }}"
                                    ));
                                } else {
                                    self.bind_local(&sname, elem_ty.clone());
                                    self.em.writeln(&format!("let {sname} = {tmp}[{i}usize]"));
                                }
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
                let vn = safe_ident(var);
                if *is_in {
                    if let Some(ity) = self.infer_type(iter) {
                        if let Some(inner) = ity.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                            if let Some((kty, _)) = split_top_level_commas(inner).split_first() {
                                let is = self.render_expr(iter, None);
                                self.em.writeln(&format!("for ({vn}, _) in {is} {{"));
                                self.em.indent += 1;
                                self.local_types.push(BTreeMap::from([(vn.clone(), (*kty).to_owned())]));
                                self.for_steps.push(None);
                                self.emit_stmt_body(body);
                                self.for_steps.pop();
                                self.local_types.pop();
                                self.em.indent -= 1;
                                self.em.writeln("}");
                                return;
                            }
                        }
                        if ity.starts_with("Vec<") {
                            let is = self.render_expr(iter, None);
                            let idx = self.next_tmp("fi");
                            self.em.writeln(&format!("for {idx} in 0usize..({is}).len() {{"));
                            self.em.indent += 1;
                            self.local_types.push(BTreeMap::from([(vn.clone(), "String".to_owned())]));
                            self.em.writeln(&format!("let {vn} = \"{{{idx}}}\""));
                            self.for_steps.push(None);
                            self.emit_stmt_body(body);
                            self.for_steps.pop();
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("}");
                            return;
                        }
                        if let Some(shape) = self.struct_shapes.get(base_type_name(&ity)).cloned() {
                            let keys: Vec<String> = shape
                                .iter()
                                .map(|(fk, _)| escape_slime_string(fk))
                                .collect();
                            self.em.writeln(&format!("for {vn} in [{}] {{", keys.join(", ")));
                            self.em.indent += 1;
                            self.local_types.push(BTreeMap::from([(vn.clone(), "str".to_owned())]));
                            self.for_steps.push(None);
                            self.emit_stmt_body(body);
                            self.for_steps.pop();
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("}");
                            return;
                        }
                    }
                    self.em
                        .diag("M_TS_FOR_IN", *line, "`for..in` dynamic key iteration requires Map/struct refactor");
                }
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
                let (throws_n, all_err_throws, in_loop) = scan_direct_throws(try_body, false);
                let can_lower_try = !self.in_arrow
                    && !self.in_async_fn
                    && self.try_err_var.is_none()
                    && all_err_throws
                    && !in_loop
                    && !stmt_has_continue(try_body)
                    && !stmt_has_return(try_body)
                    && throws_n > 0;
                if can_lower_try {
                    if !finally_body.is_empty() {
                        self.em.writeln("defer {");
                        self.em.indent += 1;
                        for s in finally_body {
                            self.emit_stmt(s);
                        }
                        self.em.indent -= 1;
                        self.em.writeln("}");
                    }
                    let err_tmp = self.next_tmp("err");
                    self.em.writeln(&format!("let mut {err_tmp}: Option<String> = None"));
                    self.em.writeln("loop {");
                    self.em.indent += 1;
                    let prev_try = self.try_err_var.replace(err_tmp.clone());
                    self.local_types.push(BTreeMap::new());
                    for s in try_body {
                        self.emit_stmt(s);
                    }
                    self.local_types.pop();
                    self.try_err_var = prev_try;
                    self.em.writeln("break");
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    if !catch_body.is_empty() {
                        let cv = safe_ident(catch_var.as_deref().unwrap_or("_err"));
                        self.em.writeln(&format!("if let Some({cv}) = {err_tmp} {{"));
                        self.em.indent += 1;
                        self.local_types.push(BTreeMap::from([(cv, "String".to_owned())]));
                        for s in catch_body {
                            self.emit_stmt(s);
                        }
                        self.local_types.pop();
                        self.em.indent -= 1;
                        self.em.writeln("}");
                    }
                    return;
                }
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
                if let Some(err_tmp) = self.try_err_var.clone() {
                    if is_error_throw(expr) {
                        let msg = match expr {
                            Expr::New(_, _, args, _) | Expr::Call(_, args, false, _) => match args.first() {
                                Some(a) => self.render_expr(a, Some("String")),
                                None => "String.from(\"error\")".to_owned(),
                            },
                            _ => "String.from(\"error\")".to_owned(),
                        };
                        self.em.writeln(&format!("{err_tmp} = Some({msg}); break"));
                        return;
                    }
                }
                if self.in_result_fn && !self.in_arrow && is_error_throw(expr) {
                    let msg = match expr {
                        Expr::New(_, _, args, _) | Expr::Call(_, args, false, _) => match args.first() {
                            Some(a) => self.render_expr(a, Some("String")),
                            None => "String.from(\"error\")".to_owned(),
                        },
                        _ => "String.from(\"error\")".to_owned(),
                    };
                    self.em.writeln(&format!("return Err({msg})"));
                    return;
                }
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
                        if self.in_result_fn && !self.in_arrow {
                            self.em.writeln(&format!("return Ok({s})"));
                        } else {
                            self.em.writeln(&format!("return {s}"));
                        }
                    }
                    None => {
                        if self.in_result_fn && !self.in_arrow {
                            self.em.writeln("return Ok(())");
                        } else {
                            self.em.writeln("return");
                        }
                    }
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
            Expr::Call(callee, args, optional, line) => {
                if *optional {
                    if let Some(cty) = self.infer_type(callee) {
                        if cty.starts_with("Option<fn(") {
                            let c = self.render_expr(callee, None);
                            let tmp = self.next_tmp("fn");
                            let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                            return format!("match {c} {{ Some({tmp}) => Some({tmp}({})), None => None }}", rendered.join(", "));
                        }
                    }
                    self.em.diag("M_TS_OPTIONAL_CHAIN", *line, "verify optional call `?.()` Option match");
                }
                self.render_call(callee, args, *line)
            }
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
            Expr::Object(props, _) => {
                if let Some((_, first_expr)) = props.first().filter(|(k, _)| k == "...") {
                    if let Some(ft) = self.infer_type(first_expr) {
                        let resolved = self.type_alias_map.get(base_type_name(&ft)).cloned().unwrap_or(ft);
                        if resolved.starts_with("Map<") || self.struct_shapes.contains_key(base_type_name(&resolved)) {
                            return Some(resolved);
                        }
                    }
                }
                None
            }
            Expr::Array(elems, _) => {
                let et = elems.first().and_then(|e| self.infer_type(e)).unwrap_or_else(|| "f64".to_owned());
                Some(format!("Vec<{et}>"))
            }
            Expr::Index(base, _, optional, _) => {
                let bty = self.infer_type(base)?;
                let target = if *optional {
                    bty.strip_prefix("Option<")?.strip_suffix('>')?.to_owned()
                } else {
                    bty
                };
                let out = if matches!(target.as_str(), "str" | "String") {
                    "u8".to_owned()
                } else if let Some(inner) = target.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                    let parts = split_top_level_commas(inner);
                    if parts.len() == 2 {
                        return Some(format!("Option<{}>", parts[1]));
                    }
                    return None;
                } else {
                    target.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')).map(str::to_owned)?
                };
                if *optional {
                    Some(format!("Option<{out}>"))
                } else {
                    Some(out)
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
                    return if *optional {
                        Some("Option<f64>".to_owned())
                    } else {
                        Some("f64".to_owned())
                    };
                }
                let bty = self.infer_type(base)?;
                let target_ty = if *optional {
                    bty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')).unwrap_or(bty.as_str()).to_owned()
                } else {
                    bty
                };
                let fname = safe_ident(field);
                let base_t = base_type_name(&target_ty);
                let out = self
                    .struct_shapes
                    .get(base_t)
                    .and_then(|fs| fs.iter().find(|(k, _)| *k == fname).map(|(_, t)| t.clone()))
                    .or_else(|| self.method_ret_types.get(&(base_t.to_owned(), fname)).cloned())?;
                if *optional && !out.starts_with("Option<") {
                    Some(format!("Option<{out}>"))
                } else {
                    Some(out)
                }
            }
            Expr::Call(callee, args, opt_call, _) => {
                if let Expr::Ident(n, _) = callee.as_ref() {
                    let rt = self.fn_ret_types.get(&safe_ident(n)).cloned()?;
                    return if *opt_call && !rt.starts_with("Option<") {
                        Some(format!("Option<{rt}>"))
                    } else {
                        Some(rt)
                    };
                }
                if let Expr::Member { base, field, optional, .. } = callee.as_ref() {
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Math") {
                        return Some("f64".to_owned());
                    }
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Array") && field == "isArray" {
                        return Some("bool".to_owned());
                    }
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Number") {
                        return Some("bool".to_owned());
                    }
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Object") && field == "is" {
                        return Some("bool".to_owned());
                    }
                    if matches!(base.as_ref(), Expr::Ident(n, _) if n == "Object") && matches!(field.as_str(), "keys" | "values" | "entries") {
                        if let Some(oty) = args.first().and_then(|a| self.infer_type(a)) {
                            let resolved = self.type_alias_map.get(base_type_name(&oty)).map(String::as_str).unwrap_or(&oty);
                            if let Some(inner) = resolved.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                                let parts = split_top_level_commas(inner);
                                if parts.len() == 2 {
                                    return Some(match field.as_str() {
                                        "keys" => format!("Vec<{}>", parts[0]),
                                        "values" => format!("Vec<{}>", parts[1]),
                                        _ => format!("Vec<({}, {})>", parts[0], parts[1]),
                                    });
                                }
                            }
                            if field == "keys" && self.struct_shapes.contains_key(base_type_name(resolved)) {
                                return Some("Vec<str>".to_owned());
                            }
                        }
                    }
                    let raw_bty = self.infer_type(base)?;
                    let bty = if *optional {
                        raw_bty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')).unwrap_or(raw_bty.as_str()).to_owned()
                    } else {
                        raw_bty
                    };
                    let wrap_opt = |rt: String| -> Option<String> {
                        if (*optional || *opt_call) && !rt.starts_with("Option<") {
                            Some(format!("Option<{rt}>"))
                        } else {
                            Some(rt)
                        }
                    };
                    match field.as_str() {
                        "trim" | "trimStart" | "trimEnd" | "slice" | "replaceAll" => return wrap_opt(bty),
                        "toLowerCase" | "toUpperCase" | "repeat" | "join" => return wrap_opt("String".to_owned()),
                        "startsWith" | "endsWith" | "includes" | "has" | "some" | "every" => {
                            return wrap_opt("bool".to_owned());
                        }
                        "indexOf" | "charCodeAt" => return wrap_opt("f64".to_owned()),
                        "split" => return wrap_opt("Vec<str>".to_owned()),
                        "get" => {
                            if let Some(inner) = bty.strip_prefix("Map<").and_then(|s| s.strip_suffix('>')) {
                                let parts = split_top_level_commas(inner);
                                if parts.len() == 2 {
                                    return wrap_opt(format!("Option<{}>", parts[1]));
                                }
                            }
                        }
                        "filter" => return wrap_opt(bty),
                        "map" => {
                            if let Some(Expr::Arrow { ret_ty: Some(rt), .. }) = args.first() {
                                return wrap_opt(format!("Vec<{}>", map_ts_type(rt)));
                            }
                            return wrap_opt(bty);
                        }
                        "find" => {
                            if let Some(inner) = bty.strip_prefix("Vec<").and_then(|s| s.strip_suffix('>')) {
                                return wrap_opt(format!("Option<{inner}>"));
                            }
                        }
                        "reduce" => {
                            return args.get(1).and_then(|e| self.infer_type(e)).and_then(wrap_opt);
                        }
                        _ => {
                            if let Some(rt) = self.method_ret_types.get(&(base_type_name(&bty).to_owned(), safe_ident(field))) {
                                return wrap_opt(rt.clone());
                            }
                        }
                    }
                }
                None
            }
            Expr::Unary(op, inner, _) => match *op {
                "!" => Some("bool".to_owned()),
                "typeof" => Some("str".to_owned()),
                "-" | "+" | "~" => self.infer_type(inner),
                _ => None,
            },
            Expr::Binary(op, l, r, _) => {
                if *op == "," {
                    return self.infer_type(r);
                }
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
                let mut binds = Vec::new();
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
                            if rendered.contains('"') || rendered.contains('{') {
                                let tmp = self.next_tmp("ti");
                                binds.push(format!("let {tmp} = {rendered}; "));
                                out.push('{');
                                out.push_str(&tmp);
                                out.push('}');
                            } else {
                                out.push('{');
                                out.push_str(&rendered);
                                out.push('}');
                            }
                        }
                    }
                }
                out.push('"');
                let s = if expected_ty == Some("String") {
                    format!("String.from({out})")
                } else {
                    out
                };
                if binds.is_empty() {
                    s
                } else {
                    format!("{{ {}{s} }}", binds.join(""))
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
            Expr::Object(props, line) => {
                let has_spread = props.iter().any(|(k, _)| k == "...");
                if has_spread {
                    if let Some((_, first_expr)) = props.first().filter(|(k, _)| k == "...") {
                        let first_ty = self.infer_type(first_expr).map(|t| {
                            self.type_alias_map.get(base_type_name(&t)).cloned().unwrap_or(t)
                        });
                        let map_spread = first_ty
                            .as_deref()
                            .is_some_and(|t| t.starts_with("Map<"))
                            && props[1..].iter().all(|(k, v)| {
                                k != "..." || self.infer_type(v).is_some_and(|t| {
                                    let resolved = self.type_alias_map.get(base_type_name(&t)).map(String::as_str).unwrap_or(&t);
                                    resolved.starts_with("Map<")
                                })
                            });
                        if map_spread {
                            let tmp = self.next_tmp("msp");
                            let ktmp = self.next_tmp("mk");
                            let vtmp = self.next_tmp("mv");
                            let mut out = format!(
                                "{{ let mut {tmp} = {}; ",
                                self.render_expr(first_expr, None)
                            );
                            for (k, v) in &props[1..] {
                                if k == "..." {
                                    let ov = self.render_expr(v, None);
                                    out.push_str(&format!("for ({ktmp}, {vtmp}) in {ov} {{ {tmp}.insert({ktmp}, {vtmp}) }}; "));
                                } else {
                                    out.push_str(&format!(
                                        "{tmp}.insert({}, {}); ",
                                        escape_slime_string(k),
                                        self.render_expr(v, None)
                                    ));
                                }
                            }
                            out.push_str(&format!("{tmp} }}"));
                            return out;
                        }
                        fn unwrap_opt(t: &str) -> (&str, bool) {
                            if let Some(inner) = t.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
                                (inner, true)
                            } else {
                                (t, false)
                            }
                        }
                        let first_ty_raw = first_ty.as_deref().unwrap_or("");
                        let (first_unwrapped, first_is_opt) = unwrap_opt(first_ty_raw);
                        let target_name = expected_ty
                            .map(|t| base_type_name(unwrap_opt(t).0))
                            .filter(|n| self.struct_shapes.contains_key(*n))
                            .or_else(|| {
                                let n = base_type_name(first_unwrapped);
                                self.struct_shapes.contains_key(n).then_some(n)
                            })
                            .map(str::to_owned);
                        if let Some(base_et) = target_name {
                            if let Some(shape) = self.struct_shapes.get(&base_et).cloned() {
                                let all_spreads_compatible = props[1..].iter().all(|(k, v)| {
                                    if k != "..." {
                                        return shape.iter().any(|(fk, _)| *fk == safe_ident(k));
                                    }
                                    let Some(vty) = self.infer_type(v) else { return false };
                                    let vb = base_type_name(unwrap_opt(&vty).0);
                                    vb == base_et
                                        || self.struct_shapes.get(vb).is_some_and(|oshape| {
                                            oshape.iter().all(|(ok, _)| shape.iter().any(|(sk, _)| sk == ok))
                                        })
                                });
                                if all_spreads_compatible
                                    && base_type_name(first_unwrapped) == base_et
                                {
                                    let tmp = self.next_tmp("sp");
                                    let first_val = self.render_expr(first_expr, expected_ty);
                                    let init_expr = if first_is_opt {
                                        let def_fields: Vec<String> = shape
                                            .iter()
                                            .map(|(fk, ft)| format!("{fk}: {}", lower::ts_default_value(ft)))
                                            .collect();
                                        format!("match {first_val} {{ Some(_ts_sb) => _ts_sb, None => {base_et} {{ {} }} }}", def_fields.join(", "))
                                    } else {
                                        first_val
                                    };
                                    let mut out = format!("{{ let mut {tmp} = {init_expr}; ");
                                    for (k, v) in &props[1..] {
                                        if k == "..." {
                                            let vty = self.infer_type(v).unwrap_or_default();
                                            let (vu, v_opt) = unwrap_opt(&vty);
                                            let vb = base_type_name(vu);
                                            let oshape = self.struct_shapes.get(vb).cloned().unwrap_or_else(|| shape.clone());
                                            let otmp = self.next_tmp("so");
                                            if v_opt {
                                                out.push_str(&format!("if let Some({otmp}) = {} {{ ", self.render_expr(v, None)));
                                                for (ok, _) in oshape {
                                                    out.push_str(&format!("{tmp}.{ok} = {otmp}.{ok}; "));
                                                }
                                                out.push_str("}; ");
                                            } else {
                                                out.push_str(&format!("let {otmp} = {}; ", self.render_expr(v, None)));
                                                for (ok, _) in oshape {
                                                    out.push_str(&format!("{tmp}.{ok} = {otmp}.{ok}; "));
                                                }
                                            }
                                        } else {
                                            let sk = safe_ident(k);
                                            let ft = shape.iter().find(|(fk, _)| *fk == sk).map(|(_, t)| t.as_str());
                                            out.push_str(&format!("{tmp}.{sk} = {}; ", self.render_call_arg(v, ft)));
                                        }
                                    }
                                    out.push_str(&format!("{tmp} }}"));
                                    return out;
                                }
                            }
                        }
                    }
                    self.em.diag("M_TS_DYNAMIC", *line, "object spread requires known struct shape");
                }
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
                                format!("{sk}: {}", self.render_call_arg(v, ft))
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
                    type_alias_map: self.type_alias_map.clone(),
                    fn_result_fns: self.fn_result_fns.clone(),
                    in_result_fn: false,
                    in_arrow: true,
                    in_async_fn: *is_async || self.in_async_fn,
                    try_err_var: None,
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
                "typeof" => {
                    if matches!(inner.as_ref(), Expr::Num(s, _) if s.ends_with('n')) {
                        return "\"bigint\"".to_owned();
                    }
                    if let Some(ty) = self.infer_type(inner) {
                        if let Some(s) = static_typeof(&ty, &self.struct_shapes, &self.union_defs) {
                            return format!("\"{s}\"");
                        }
                        if let Some(inner_ty) = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
                            if let Some(s) = static_typeof(inner_ty, &self.struct_shapes, &self.union_defs) {
                                let v = self.render_expr(inner, None);
                                return format!("match {v} {{ Some(_) => \"{s}\", None => \"undefined\" }}");
                            }
                        }
                    }
                    self.em.diag("M_TS_DYNAMIC", *line, "`typeof` requires static Slime type/collection refactor".to_owned());
                    format!("\"\" /* typeof {} */", self.render_expr(inner, None))
                }
                "delete" => {
                    if let Expr::Index(base, idx, false, _) = inner.as_ref() {
                        if self.infer_type(base).as_deref().is_some_and(|t| t.starts_with("Map<")) {
                            let b = self.render_expr(base, None);
                            let k = self.render_expr(idx, None);
                            return format!("let _ = {b}.remove({k})");
                        }
                    }
                    self.em.diag("M_TS_DYNAMIC", *line, format!("`{op}` requires static Slime type/collection refactor"));
                    format!("\"\" /* {op} {} */", self.render_expr(inner, None))
                }
                "-" if matches!(inner.as_ref(), Expr::Binary(..)) => {
                    format!("-({})", self.render_expr(inner, expected_ty))
                }
                "-" => format!("-{}", self.render_expr(inner, expected_ty)),
                "+" => self.render_expr(inner, expected_ty),
                "!" => {
                    let it = self.infer_type(inner);
                    if matches!(it.as_deref(), Some("str" | "String")) {
                        let s = self.render_expr(inner, None);
                        return format!("(({s}).len() == 0usize)");
                    }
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
                if *op == "," {
                    let l = self.render_expr(lhs, None);
                    let r = self.render_expr(rhs, expected_ty);
                    return format!("{{ let _ = {l}; {r} }}");
                }
                if *op == "=" {
                    if let Expr::Index(base, idx, false, _) = lhs.as_ref() {
                        if self.infer_type(base).as_deref().is_some_and(|t| t.starts_with("Map<")) {
                            let b = self.render_expr(base, None);
                            let k = self.render_expr(idx, None);
                            let v = self.render_expr(rhs, None);
                            return format!("{b}.insert({k}, {v})");
                        }
                    }
                }
                if *op == "??" {
                    let l = self.render_expr(lhs, None);
                    let r = self.render_expr(rhs, expected_ty);
                    return format!("match {l} {{ Some(_v) => _v, None => {r} }}");
                }
                if *op == "||" && matches!(expected_ty, Some("str" | "String")) {
                    let l = self.render_expr(lhs, expected_ty);
                    let r = self.render_expr(rhs, expected_ty);
                    let tmp = self.next_tmp("or");
                    return format!("{{ let {tmp} = {l}; if ({tmp}).len() > 0usize {{ {tmp} }} else {{ {r} }} }}");
                }
                if matches!(*op, "||" | "&&") && expected_ty == Some("bool") {
                    let lt = self.infer_type(lhs);
                    let rt = self.infer_type(rhs);
                    let ls = if matches!(lt.as_deref(), Some("str" | "String")) {
                        format!("(({}).len() > 0usize)", self.render_expr(lhs, None))
                    } else {
                        let v = self.render_expr(lhs, Some("bool"));
                        if matches!(lhs.as_ref(), Expr::Binary(..) | Expr::Ternary(..)) { format!("({v})") } else { v }
                    };
                    let rs = if matches!(rt.as_deref(), Some("str" | "String")) {
                        format!("(({}).len() > 0usize)", self.render_expr(rhs, None))
                    } else {
                        let v = self.render_expr(rhs, Some("bool"));
                        if matches!(rhs.as_ref(), Expr::Binary(..) | Expr::Ternary(..)) { format!("({v})") } else { v }
                    };
                    return format!("{ls} {op} {rs}");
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
            Expr::Call(callee, args, optional, line) => {
                if *optional {
                    if let Some(cty) = self.infer_type(callee) {
                        if cty.starts_with("Option<fn(") {
                            let c = self.render_expr(callee, None);
                            let tmp = self.next_tmp("fn");
                            let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
                            return format!("match {c} {{ Some({tmp}) => Some({tmp}({})), None => None }}", rendered.join(", "));
                        }
                    }
                    self.em.diag("M_TS_OPTIONAL_CHAIN", *line, "verify optional call `?.()` Option match");
                }
                self.render_call(callee, args, *line)
            }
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
            Expr::Index(base, idx, optional, line) => {
                let bty = self.infer_type(base);
                if *optional {
                    if let Some(inner) = bty.as_deref().and_then(|t| t.strip_prefix("Option<")?.strip_suffix('>')) {
                        if inner.starts_with("Vec<") || matches!(inner, "str" | "String") {
                            let tmp = self.next_tmp("oi");
                            let b = self.render_expr(base, None);
                            let i = match idx.as_ref() {
                                Expr::Num(raw, _) if !raw.contains('.') && !raw.ends_with('n') => {
                                    format!("{}usize", raw.replace('_', ""))
                                }
                                _ => format!("({}).trunc_i32().to_usize()", self.render_expr(idx, None)),
                            };
                            let target = if matches!(inner, "str" | "String") {
                                format!("{tmp}.as_bytes()")
                            } else {
                                tmp.clone()
                            };
                            return format!(
                                "match {b} {{ Some({tmp}) => if {i} < ({target}).len() {{ Some(({target})[{i}]) }} else {{ None }}, None => None }}"
                            );
                        }
                    }
                    self.em.diag("M_TS_OPTIONAL_CHAIN", *line, "verify optional indexing `?.[]` Option match");
                }
                let mut b = self.render_expr(base, None);
                if matches!(bty.as_deref(), Some(t) if t.starts_with("Map<")) {
                    let i = self.render_expr(idx, None);
                    return format!("{b}.get({i})");
                }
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
                            if (field == "length" || field == "size")
                                && (inner.starts_with("Vec<")
                                    || inner.starts_with("Map<")
                                    || inner.starts_with("Set<")
                                    || matches!(inner, "str" | "String"))
                            {
                                let b = self.render_expr(base, None);
                                let tmp = self.next_tmp("opt");
                                return format!("match {b} {{ Some({tmp}) => Some({tmp}.len().to_f64()), None => None }}");
                            }
                            let base_inner = base_type_name(inner);
                            let field_ty = self
                                .struct_shapes
                                .get(base_inner)
                                .and_then(|fs| fs.iter().find(|(k, _)| *k == sf).map(|(_, t)| t.clone()));
                            if let Some(ft) = field_ty {
                                let b = self.render_expr(base, None);
                                let tmp = self.next_tmp("opt");
                                if ft.starts_with("Option<") {
                                    return format!("match {b} {{ Some({tmp}) => {tmp}.{sf}, None => None }}");
                                }
                                return format!("match {b} {{ Some({tmp}) => Some({tmp}.{sf}), None => None }}");
                            }
                        } else if bty != "Any" {
                            let sf = safe_ident(field);
                            if (field == "length" || field == "size")
                                && (bty.starts_with("Vec<")
                                    || bty.starts_with("Map<")
                                    || bty.starts_with("Set<")
                                    || matches!(bty.as_str(), "str" | "String"))
                            {
                                let b = self.render_expr(base, None);
                                return format!("Some(({b}).len().to_f64())");
                            }
                            if let Some(ft) = self
                                .struct_shapes
                                .get(base_type_name(&bty))
                                .and_then(|fs| fs.iter().find(|(k, _)| *k == sf).map(|(_, t)| t.clone()))
                            {
                                let b = self.render_expr(base, None);
                                if ft.starts_with("Option<") {
                                    return format!("({b}).{sf}");
                                }
                                return format!("Some(({b}).{sf})");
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

    fn render_call(&mut self, callee: &Expr, args: &[Expr], line: usize) -> String {
        if let Expr::Member { base, field, optional, .. } = callee {
            if *optional {
                if let Some(lowered) = self.try_render_optional_method_call(base, field, args) {
                    return lowered;
                }
                self.em.diag("M_TS_OPTIONAL_CHAIN", line, "verify optional method call `?.()` Option match");
            }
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
                if let Expr::Call(ec, eargs, false, _) = base.as_ref() {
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
        let call_s = format!("{c}({})", rendered.join(", "));
        if self.in_result_fn && !self.in_arrow {
            if let Expr::Ident(n, _) = callee {
                if self.fn_result_fns.contains(&safe_ident(n)) {
                    return format!("{call_s}?");
                }
            }
        }
        call_s
    }

    fn render_call_arg(&mut self, expr: &Expr, expected: Option<&str>) -> String {
        let inferred = self.infer_type(expr);
        if let Some(inner) = expected.and_then(|t| t.strip_prefix("Option<")?.strip_suffix('>')) {
            if !matches!(expr, Expr::Null(_) | Expr::Undefined(_))
                && !inferred.as_deref().is_some_and(|t| t.starts_with("Option<"))
            {
                let val = self.render_expr(expr, Some(inner));
                if inferred.as_deref() == Some(inner) || val != "None" {
                    return format!("Some({val})");
                }
                return val;
            }
        }
        self.render_expr(expr, expected)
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

fn stmts_call_any_direct(stmts: &[Stmt], targets: &BTreeSet<String>) -> bool {
    fn in_expr(e: &Expr, targets: &BTreeSet<String>) -> bool {
        match e {
            Expr::Call(callee, args, _, _) => {
                matches!(callee.as_ref(), Expr::Ident(n, _) if targets.contains(&safe_ident(n)))
                    || in_expr(callee, targets)
                    || args.iter().any(|a| in_expr(a, targets))
            }
            Expr::Unary(_, x, _) | Expr::Postfix(_, x, _) | Expr::As(x, _, _) => in_expr(x, targets),
            Expr::Binary(_, l, r, _) | Expr::Index(l, r, _, _) => in_expr(l, targets) || in_expr(r, targets),
            Expr::Ternary(c, t, f, _) => in_expr(c, targets) || in_expr(t, targets) || in_expr(f, targets),
            Expr::Member { base, .. } => in_expr(base, targets),
            Expr::Array(es, _) => es.iter().any(|x| in_expr(x, targets)),
            Expr::Object(ps, _) => ps.iter().any(|(_, x)| in_expr(x, targets)),
            Expr::New(c, _, args, _) => in_expr(c, targets) || args.iter().any(|a| in_expr(a, targets)),
            Expr::Arrow { .. } => false,
            _ => false,
        }
    }
    stmts.iter().any(|s| match s {
        Stmt::Block(ss, _) | Stmt::Decls(ss) => stmts_call_any_direct(ss, targets),
        Stmt::Var { init: Some(e), .. }
        | Stmt::ObjectBinding(_, e, _)
        | Stmt::ArrayBinding(_, e, _)
        | Stmt::Return(Some(e), _)
        | Stmt::Throw(e, _)
        | Stmt::Expr(e, _) => in_expr(e, targets),
        Stmt::If { cond, then_s, else_s, .. } => {
            in_expr(cond, targets)
                || stmts_call_any_direct(std::slice::from_ref(then_s.as_ref()), targets)
                || else_s.as_deref().is_some_and(|e| stmts_call_any_direct(std::slice::from_ref(e), targets))
        }
        Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
            in_expr(cond, targets) || stmts_call_any_direct(std::slice::from_ref(body.as_ref()), targets)
        }
        Stmt::For { init, cond, step, body, .. } => {
            init.as_deref().is_some_and(|i| stmts_call_any_direct(std::slice::from_ref(i), targets))
                || cond.as_ref().is_some_and(|c| in_expr(c, targets))
                || step.as_ref().is_some_and(|st| in_expr(st, targets))
                || stmts_call_any_direct(std::slice::from_ref(body.as_ref()), targets)
        }
        Stmt::ForEach { iter, body, .. } => {
            in_expr(iter, targets) || stmts_call_any_direct(std::slice::from_ref(body.as_ref()), targets)
        }
        Stmt::Switch { expr, cases, .. } => {
            in_expr(expr, targets)
                || cases.iter().any(|c| {
                    c.expr.as_ref().is_some_and(|e| in_expr(e, targets))
                        || stmts_call_any_direct(&c.body, targets)
                })
        }
        Stmt::Try { .. } => false,
        _ => false,
    })
}

fn returns_bool_expr(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(Some(e), _) => matches!(
            e,
            Expr::Bool(..)
                | Expr::Unary("!", _, _)
                | Expr::Binary("===" | "!==" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||", ..)
        ) || matches!(
            e,
            Expr::Call(callee, _, _, _)
                if matches!(callee.as_ref(), Expr::Member { field, .. } if matches!(field.as_str(), "some" | "every" | "includes" | "startsWith" | "endsWith" | "has"))
        ),
        _ => false,
    })
}

fn returns_template(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Return(Some(Expr::Template(..)), _) => true,
        Stmt::Return(Some(Expr::Binary("+", ..)), _) => true,
        Stmt::Return(Some(Expr::Ternary(_, t, f, _)), _)
            if matches!(t.as_ref(), Expr::Template(..) | Expr::Binary("+", ..))
                || matches!(f.as_ref(), Expr::Template(..) | Expr::Binary("+", ..)) =>
        {
            true
        }
        Stmt::Return(Some(Expr::Call(callee, _, _, _)), _)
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
                    Expr::Index(base, _, _, _) => {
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
        Expr::Call(callee, args, _, _) => {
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
        Expr::Index(base, idx, _, _) => {
            collect_ts_mut_expr(base, fn_mut_params, out);
            collect_ts_mut_expr(idx, fn_mut_params, out);
        }
        _ => {}
    }
}
