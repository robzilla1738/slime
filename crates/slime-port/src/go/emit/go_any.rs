//! Closed-world tagged enum lowering for concrete Go `any`/`interface{}` type assertions,
//! type switches, and single-object non-nil value-pointer parameter/receiver analysis.

use super::{map_go_type, safe_ident, Expr, FuncDecl, GoCtx, GoFile, GoType, Stmt};
use std::collections::{BTreeMap, BTreeSet};

/// Maps a concrete Go type spelling (from `x.(T)` or `case T:`) to a `_GoAny` variant tag
/// and corresponding Slime type. Returns `None` for open/dynamic interfaces (`interface{}`, `any`),
/// `reflect.*`, channels, or unresolvable types so callers keep diagnostics honest.
pub(super) fn concrete_variant(
    raw: &str,
    known_types: &BTreeSet<String>,
    concrete_traits: &BTreeMap<String, Vec<String>>,
    type_params: &BTreeSet<String>,
) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "type" {
        return None;
    }
    if trimmed == "nil" {
        return Some(("Nil".to_owned(), "()".to_owned()));
    }
    if matches!(trimmed, "any" | "interface{}" | "interface") {
        return None;
    }
    if trimmed.starts_with("reflect.") || trimmed.starts_with("chan ") || trimmed.starts_with("<-chan") {
        return None;
    }
    match trimmed {
        "bool" => return Some(("Bool".to_owned(), "bool".to_owned())),
        "int" | "int64" => return Some(("I64".to_owned(), "i64".to_owned())),
        "int32" | "rune" => return Some(("I32".to_owned(), "i32".to_owned())),
        "int16" => return Some(("I16".to_owned(), "i16".to_owned())),
        "int8" => return Some(("I8".to_owned(), "i8".to_owned())),
        "uint" | "uint64" | "uintptr" => return Some(("U64".to_owned(), "u64".to_owned())),
        "uint32" => return Some(("U32".to_owned(), "u32".to_owned())),
        "uint16" => return Some(("U16".to_owned(), "u16".to_owned())),
        "uint8" | "byte" => return Some(("U8".to_owned(), "u8".to_owned())),
        "float32" => return Some(("F32".to_owned(), "f32".to_owned())),
        "float64" => return Some(("F64".to_owned(), "f64".to_owned())),
        "complex64" => return Some(("C64".to_owned(), "_GoComplex64".to_owned())),
        "complex128" => return Some(("C128".to_owned(), "_GoComplex128".to_owned())),
        "string" => return Some(("Str".to_owned(), "str".to_owned())),
        "json.Number" => return Some(("JsonNumber".to_owned(), "str".to_owned())),
        "template.HTML" => return Some(("TemplateHTML".to_owned(), "str".to_owned())),
        "template.URL" => return Some(("TemplateURL".to_owned(), "str".to_owned())),
        "template.JS" => return Some(("TemplateJS".to_owned(), "str".to_owned())),
        "template.CSS" => return Some(("TemplateCSS".to_owned(), "str".to_owned())),
        "template.HTMLAttr" => return Some(("TemplateHTMLAttr".to_owned(), "str".to_owned())),
        "time.Weekday" => return Some(("Weekday".to_owned(), "i64".to_owned())),
        "time.Month" => return Some(("Month".to_owned(), "i64".to_owned())),
        "time.Location" => return Some(("Location".to_owned(), "Location".to_owned())),
        "[]byte" | "[]uint8" => return Some(("Bytes".to_owned(), "Vec<u8>".to_owned())),
        "[]string" => return Some(("StrSlice".to_owned(), "Vec<str>".to_owned())),
        "[]bool" => return Some(("BoolSlice".to_owned(), "Vec<bool>".to_owned())),
        "[]int" | "[]int64" => return Some(("I64Slice".to_owned(), "Vec<i64>".to_owned())),
        "[]int32" | "[]rune" => return Some(("I32Slice".to_owned(), "Vec<i32>".to_owned())),
        "[]uint" | "[]uint64" => return Some(("U64Slice".to_owned(), "Vec<u64>".to_owned())),
        "[]uint32" => return Some(("U32Slice".to_owned(), "Vec<u32>".to_owned())),
        "[]float32" => return Some(("F32Slice".to_owned(), "Vec<f32>".to_owned())),
        "[]float64" => return Some(("F64Slice".to_owned(), "Vec<f64>".to_owned())),
        "[]any" | "[]interface{}" | "[]interface" => {
            return Some(("AnySlice".to_owned(), "Vec<_GoAny>".to_owned()))
        }
        "map[string]any" | "map[string]interface{}" | "map[string]interface" => {
            return Some(("AnyMap".to_owned(), "Map<str, _GoAny>".to_owned()))
        }
        "map[string]string" => {
            return Some(("StrMap".to_owned(), "Map<str, str>".to_owned()))
        }
        "map[string]int" | "map[string]int64" => {
            return Some(("I64Map".to_owned(), "Map<str, i64>".to_owned()))
        }
        "map[string]bool" => {
            return Some(("BoolMap".to_owned(), "Map<str, bool>".to_owned()))
        }
        "map[string]float64" => {
            return Some(("F64Map".to_owned(), "Map<str, f64>".to_owned()))
        }
        "[]map[string]any" | "[]map[string]interface{}" | "[]map[string]interface" => {
            return Some(("AnyMapSlice".to_owned(), "Vec<Map<str, _GoAny>>".to_owned()))
        }
        "[]map[string]string" => {
            return Some(("StrMapSlice".to_owned(), "Vec<Map<str, str>>".to_owned()))
        }
        "error" => return Some(("Err".to_owned(), "str".to_owned())),
        _ => {}
    }
    if let Some(inner) = trimmed.strip_prefix('*') {
        let (tag, ty) = concrete_variant(inner, known_types, concrete_traits, type_params)?;
        if tag == "Nil" {
            return None;
        }
        return Some((tag, ty));
    }
    if let Some(inner) = trimmed.strip_prefix("[]") {
        let (tag, ty) = concrete_variant(inner, known_types, concrete_traits, type_params)?;
        if tag == "Nil" {
            return None;
        }
        return Some((format!("{tag}Slice"), format!("Vec<{ty}>")));
    }
    if let Some(rest) = trimmed.strip_prefix("map[") {
        if let Some((k, v)) = split_map_short(rest) {
            let key_var = if matches!(k.trim(), "any" | "interface{}" | "interface") {
                Some(("Any".to_owned(), "_GoAny".to_owned()))
            } else {
                concrete_variant(k, known_types, concrete_traits, type_params)
            };
            let val_var = if matches!(v.trim(), "any" | "interface{}" | "interface") {
                Some(("Any".to_owned(), "_GoAny".to_owned()))
            } else {
                concrete_variant(v, known_types, concrete_traits, type_params)
            };
            let (kt, kty) = key_var?;
            let (vt, vty) = val_var?;
            if kt == "Nil" || vt == "Nil" {
                return None;
            }
            return Some((format!("{kt}_{vt}_Map"), format!("Map<{kty}, {vty}>")));
        }
    }
    if trimmed == "time.Duration" {
        return Some(("Duration".to_owned(), "i64".to_owned()));
    }
    if trimmed == "time.Time" {
        return Some(("Time".to_owned(), "u64".to_owned()));
    }
    // Same-package or cross-package concrete named types (never open interfaces)
    // and generic type parameters declared on the enclosing function.
    let leaf = safe_ident(trimmed.rsplit('.').next().unwrap_or(trimmed));
    if (known_types.contains(&leaf) && !concrete_traits.contains_key(&leaf))
        || (!trimmed.contains('.') && type_params.contains(&leaf))
    {
        return Some((format!("T_{leaf}"), leaf));
    }
    // Wait: allow concrete traits declared in the package? No, keep interface-to-interface assertions flagged.
    None
}

fn split_map_short(rest: &str) -> Option<(&str, &str)> {
    let mut depth = 1usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&rest[..idx], &rest[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// Converts a short Go type spelling (as stored in `Expr::TypeAssert`) into a Slime type string.
pub(super) fn map_short_type(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "bool" => "bool".to_owned(),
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
        "string" | "error" => "str".to_owned(),
        "any" | "interface{}" | "interface" => "Any".to_owned(),
        "time.Duration" => "i64".to_owned(),
        "time.Time" => "u64".to_owned(),
        _ => {
            if let Some(inner) = trimmed.strip_prefix('*') {
                return map_short_type(inner);
            }
            if let Some(inner) = trimmed.strip_prefix("[]") {
                return format!("Vec<{}>", map_short_type(inner));
            }
            if let Some(rest) = trimmed.strip_prefix("map[") {
                if let Some((k, v)) = split_map_short(rest) {
                    return format!("Map<{}, {}>", map_short_type(k), map_short_type(v));
                }
            }
            safe_ident(trimmed.rsplit('.').next().unwrap_or(trimmed))
        }
    }
}

/// Extracts a short Go type spelling from a type-switch `case` expression AST node.
pub(super) fn expr_as_type_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident(n, _) => Some(n.clone()),
        Expr::Selector(base, sel, _) => Some(format!("{}.{}", expr_as_type_name(base)?, sel)),
        Expr::Unary("*", inner, _) => Some(format!("*{}", expr_as_type_name(inner)?)),
        Expr::TypeArg(ty, _) => Some(fmt_type_short(ty)),
        _ => None,
    }
}

fn fmt_type_short(ty: &GoType) -> String {
    match ty {
        GoType::Named(n) => n.clone(),
        GoType::Ptr(inner) => format!("*{}", fmt_type_short(inner)),
        GoType::Slice(inner) => format!("[]{}", fmt_type_short(inner)),
        GoType::Array(n, inner) => format!("[{n}]{}", fmt_type_short(inner)),
        GoType::Map(k, v) => format!("map[{}]{}", fmt_type_short(k), fmt_type_short(v)),
        GoType::Chan(inner) => format!("chan {}", fmt_type_short(inner)),
        GoType::Interface(ms) if ms.is_empty() => "interface{}".to_owned(),
        GoType::Interface(_) => "interface".to_owned(),
        _ => "interface".to_owned(),
    }
}

/// Renders the package-level `_GoAny` enum if any concrete variant or `_GoAny` param was used.
pub(super) fn render_go_any_enum(variants: &BTreeMap<String, String>, uses_go_any: bool) -> String {
    if variants.is_empty() && !uses_go_any {
        return String::new();
    }
    let mut out = String::new();
    if variants.values().any(|t| t.contains("_GoComplex64")) {
        out.push_str("@copy\npub struct _GoComplex64 { pub re: f32, pub im: f32 }\n\n");
    }
    if variants.values().any(|t| t.contains("_GoComplex128")) {
        out.push_str("@copy\npub struct _GoComplex128 { pub re: f64, pub im: f64 }\n\n");
    }
    out.push_str("pub enum _GoAny {\n");
    for (tag, ty) in variants {
        if ty == "()" {
            out.push_str(&format!("    {tag},\n"));
        } else {
            out.push_str(&format!("    {tag}({ty}),\n"));
        }
    }
    out.push_str("    Other,\n}\n\n");
    out
}

/// Collects pointer receiver/parameter names that are safe single-object non-nil value pointers:
/// never compared to `nil`, never rebound, never returned as a pointer, never address-taken,
/// and never passed into `unsafe.*`.
pub(super) fn safe_value_ptrs(f: &FuncDecl) -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    if let Some(recv) = &f.receiver {
        if matches!(recv.ty, GoType::Ptr(_)) && !recv.name.is_empty() {
            candidates.insert(safe_ident(&recv.name));
        }
    }
    for p in &f.params {
        if matches!(p.ty, GoType::Ptr(_)) && !p.name.is_empty() {
            candidates.insert(safe_ident(&p.name));
        }
    }
    let Some(body) = &f.body else {
        return BTreeSet::new();
    };
    let mut decl_counts: BTreeMap<String, usize> = candidates.iter().map(|n| (n.clone(), 1)).collect();
    collect_fresh_local_ptrs(body, &mut candidates, &mut decl_counts);
    candidates.retain(|n| decl_counts.get(n).copied().unwrap_or(0) <= 1);
    if candidates.is_empty() {
        return candidates;
    }
    let mut tainted = BTreeSet::new();
    scan_tainted_ptrs(body, &candidates, &mut tainted);
    for t in tainted {
        candidates.remove(&t);
    }
    candidates
}

/// Collects pointer parameter names (never receiver) that are compared against `nil`,
/// read via `*p`, never rebound, never written through `*p = ...`, never address-taken,
/// never shadowed, never returned directly, never passed to `unsafe.*` or other callees,
/// and therefore cleanly lower to `Option<T>` with `.is_some()` / `.is_none()` / `.unwrap()`.
pub(super) fn nullable_ptr_params(f: &FuncDecl) -> BTreeSet<String> {
    let Some(body) = &f.body else {
        return BTreeSet::new();
    };
    let mut candidates = BTreeSet::new();
    for p in &f.params {
        if matches!(p.ty, GoType::Ptr(_)) && !p.name.is_empty() && p.name != "_" {
            candidates.insert(safe_ident(&p.name));
        }
    }
    if candidates.is_empty() {
        return candidates;
    }
    let mut decl_counts: BTreeMap<String, usize> = candidates.iter().map(|n| (n.clone(), 1)).collect();
    let mut dummy = BTreeSet::new();
    collect_fresh_local_ptrs(body, &mut dummy, &mut decl_counts);
    candidates.retain(|n| decl_counts.get(n).copied().unwrap_or(0) <= 1);
    let mut nil_compared = BTreeSet::new();
    let mut bad = BTreeSet::new();
    scan_nullable_stmts(body, &candidates, &mut nil_compared, &mut bad);
    candidates.retain(|n| nil_compared.contains(n) && !bad.contains(n));
    candidates
}

fn scan_nullable_stmts(
    stmts: &[Stmt],
    cands: &BTreeSet<String>,
    nil_compared: &mut BTreeSet<String>,
    bad: &mut BTreeSet<String>,
) {
    for st in stmts {
        match st {
            Stmt::ShortVar(_, rhs, _) | Stmt::Return(rhs, _) => {
                for e in rhs {
                    if let Expr::Ident(n, _) = e {
                        let sn = safe_ident(n);
                        if matches!(st, Stmt::Return(..)) && cands.contains(&sn) {
                            bad.insert(sn);
                        }
                    }
                    scan_nullable_expr(e, cands, nil_compared, bad, false);
                }
            }
            Stmt::Var(specs) => {
                for sp in specs {
                    for e in &sp.values {
                        scan_nullable_expr(e, cands, nil_compared, bad, false);
                    }
                }
            }
            Stmt::Assign { lhs, rhs, .. } => {
                for l in lhs {
                    // Direct rebinding `p = ...` or write-through `*p = ...` or field write `p.f = ...` disqualifies `p`.
                    if let Some(root) = super::go_root_ident(l) {
                        let sn = safe_ident(&root);
                        if cands.contains(&sn) {
                            bad.insert(sn);
                        }
                    }
                    if let Expr::Unary("*", inner, _) = l {
                        if let Expr::Ident(n, _) = inner.as_ref() {
                            let sn = safe_ident(n);
                            if cands.contains(&sn) {
                                bad.insert(sn);
                            }
                        }
                    }
                    scan_nullable_expr(l, cands, nil_compared, bad, false);
                }
                for r in rhs {
                    scan_nullable_expr(r, cands, nil_compared, bad, false);
                }
            }
            Stmt::IncDec(e, _, _) => {
                if let Some(root) = super::go_root_ident(e) {
                    let sn = safe_ident(&root);
                    if cands.contains(&sn) {
                        bad.insert(sn);
                    }
                }
                scan_nullable_expr(e, cands, nil_compared, bad, false);
            }
            Stmt::Expr(e, _) | Stmt::Defer(e, _) | Stmt::Go(e, _) => {
                scan_nullable_expr(e, cands, nil_compared, bad, false);
            }
            Stmt::If { init, cond, then_body, else_body, .. } => {
                if let Some(i) = init {
                    scan_nullable_stmts(std::slice::from_ref(i.as_ref()), cands, nil_compared, bad);
                }
                scan_nullable_expr(cond, cands, nil_compared, bad, false);
                scan_nullable_stmts(then_body, cands, nil_compared, bad);
                scan_nullable_stmts(else_body, cands, nil_compared, bad);
            }
            Stmt::For { init, cond, post, body, .. } => {
                if let Some(i) = init {
                    scan_nullable_stmts(std::slice::from_ref(i.as_ref()), cands, nil_compared, bad);
                }
                if let Some(c) = cond {
                    scan_nullable_expr(c, cands, nil_compared, bad, false);
                }
                if let Some(p) = post {
                    scan_nullable_stmts(std::slice::from_ref(p.as_ref()), cands, nil_compared, bad);
                }
                scan_nullable_stmts(body, cands, nil_compared, bad);
            }
            Stmt::ForRange { expr, body, .. } => {
                scan_nullable_expr(expr, cands, nil_compared, bad, false);
                scan_nullable_stmts(body, cands, nil_compared, bad);
            }
            Stmt::Switch { init, tag, cases, .. } => {
                if let Some(i) = init {
                    scan_nullable_stmts(std::slice::from_ref(i.as_ref()), cands, nil_compared, bad);
                }
                if let Some(t) = tag {
                    scan_nullable_expr(t, cands, nil_compared, bad, false);
                }
                for c in cases {
                    for e in &c.exprs {
                        scan_nullable_expr(e, cands, nil_compared, bad, false);
                    }
                    scan_nullable_stmts(&c.body, cands, nil_compared, bad);
                }
            }
            Stmt::Block(b, _) => scan_nullable_stmts(b, cands, nil_compared, bad),
            _ => {}
        }
    }
}

fn scan_nullable_expr(
    e: &Expr,
    cands: &BTreeSet<String>,
    nil_compared: &mut BTreeSet<String>,
    bad: &mut BTreeSet<String>,
    in_allowed_pos: bool,
) {
    match e {
        Expr::Ident(n, _) => {
            let sn = safe_ident(n);
            if !in_allowed_pos && cands.contains(&sn) {
                bad.insert(sn);
            }
        }
        Expr::Binary("==" | "!=", l, r, _) => {
            let l_nil = matches!(l.as_ref(), Expr::Ident(n, _) if n == "nil");
            let r_nil = matches!(r.as_ref(), Expr::Ident(n, _) if n == "nil");
            if l_nil || r_nil {
                let other = if l_nil { r.as_ref() } else { l.as_ref() };
                if let Expr::Ident(n, _) = other {
                    let sn = safe_ident(n);
                    if cands.contains(&sn) {
                        nil_compared.insert(sn);
                        return;
                    }
                }
            }
            scan_nullable_expr(l, cands, nil_compared, bad, false);
            scan_nullable_expr(r, cands, nil_compared, bad, false);
        }
        Expr::Binary(_, l, r, _) => {
            scan_nullable_expr(l, cands, nil_compared, bad, false);
            scan_nullable_expr(r, cands, nil_compared, bad, false);
        }
        Expr::Unary("*", inner, _) => {
            scan_nullable_expr(inner, cands, nil_compared, bad, true);
        }
        Expr::Unary("&", inner, _) => {
            scan_nullable_expr(inner, cands, nil_compared, bad, false);
        }
        Expr::Unary(_, inner, _) | Expr::TypeAssert(inner, _, _) => {
            scan_nullable_expr(inner, cands, nil_compared, bad, false);
        }
        Expr::Selector(base, _, _) => scan_nullable_expr(base, cands, nil_compared, bad, false),
        Expr::Index(base, idx, _) => {
            scan_nullable_expr(base, cands, nil_compared, bad, false);
            scan_nullable_expr(idx, cands, nil_compared, bad, false);
        }
        Expr::Slice(base, lo, hi, _, _) => {
            scan_nullable_expr(base, cands, nil_compared, bad, false);
            if let Some(l) = lo {
                scan_nullable_expr(l, cands, nil_compared, bad, false);
            }
            if let Some(h) = hi {
                scan_nullable_expr(h, cands, nil_compared, bad, false);
            }
        }
        Expr::Call(callee, args, _) => {
            scan_nullable_expr(callee, cands, nil_compared, bad, false);
            for a in args {
                scan_nullable_expr(a, cands, nil_compared, bad, false);
            }
        }
        Expr::CompositeLit { ty, elems, .. } => {
            let is_struct_lit = !matches!(ty, GoType::Map(..) | GoType::Slice(..) | GoType::Array(..));
            for (k, v) in elems {
                if let Some(ke) = k {
                    if !(is_struct_lit && matches!(ke, Expr::Ident(..))) {
                        scan_nullable_expr(ke, cands, nil_compared, bad, false);
                    }
                }
                scan_nullable_expr(v, cands, nil_compared, bad, false);
            }
        }
        Expr::FuncLit { body, .. } => scan_nullable_stmts(body, cands, nil_compared, bad),
        _ => {}
    }
}

fn is_fresh_alloc_ptr(e: &Expr) -> bool {
    matches!(e, Expr::Unary("&", inner, _) if matches!(inner.as_ref(), Expr::CompositeLit { .. }))
        || matches!(e, Expr::Call(c, args, _) if matches!(c.as_ref(), Expr::Ident(n, _) if n == "new") && args.len() == 1)
}

fn collect_fresh_local_ptrs(
    stmts: &[Stmt],
    cands: &mut BTreeSet<String>,
    counts: &mut BTreeMap<String, usize>,
) {
    for st in stmts {
        match st {
            Stmt::ShortVar(names, rhs, _) => {
                for n in names {
                    let sn = safe_ident(n);
                    *counts.entry(sn.clone()).or_default() += 1;
                    if names.len() == 1 && rhs.len() == 1 && is_fresh_alloc_ptr(&rhs[0]) && n != "_" {
                        cands.insert(sn);
                    }
                }
            }
            Stmt::Var(specs) => {
                for sp in specs {
                    for n in &sp.names {
                        let sn = safe_ident(n);
                        *counts.entry(sn.clone()).or_default() += 1;
                        if sp.names.len() == 1
                            && sp.values.len() == 1
                            && is_fresh_alloc_ptr(&sp.values[0])
                            && n != "_"
                        {
                            cands.insert(sn);
                        }
                    }
                }
            }
            Stmt::If { init, then_body, else_body, .. } => {
                if let Some(i) = init {
                    collect_fresh_local_ptrs(std::slice::from_ref(i.as_ref()), cands, counts);
                }
                collect_fresh_local_ptrs(then_body, cands, counts);
                collect_fresh_local_ptrs(else_body, cands, counts);
            }
            Stmt::For { init, post, body, .. } => {
                if let Some(i) = init {
                    collect_fresh_local_ptrs(std::slice::from_ref(i.as_ref()), cands, counts);
                }
                if let Some(p) = post {
                    collect_fresh_local_ptrs(std::slice::from_ref(p.as_ref()), cands, counts);
                }
                collect_fresh_local_ptrs(body, cands, counts);
            }
            Stmt::ForRange { body, .. } | Stmt::Block(body, _) => {
                collect_fresh_local_ptrs(body, cands, counts);
            }
            Stmt::Switch { init, cases, .. } => {
                if let Some(i) = init {
                    collect_fresh_local_ptrs(std::slice::from_ref(i.as_ref()), cands, counts);
                }
                for c in cases {
                    collect_fresh_local_ptrs(&c.body, cands, counts);
                }
            }
            _ => {}
        }
    }
}

fn scan_tainted_ptrs(stmts: &[Stmt], cands: &BTreeSet<String>, tainted: &mut BTreeSet<String>) {
    for st in stmts {
        match st {
            Stmt::ShortVar(_, rhs, _) => {
                for e in rhs {
                    scan_expr_taint(e, cands, tainted);
                }
            }
            Stmt::Var(specs) => {
                for sp in specs {
                    for e in &sp.values {
                        scan_expr_taint(e, cands, tainted);
                    }
                }
            }
            Stmt::Assign { lhs, rhs, .. } => {
                for l in lhs {
                    // Direct rebinding `p = q` taints `p`; `*p = v` and `p.f = v` do NOT.
                    if let Expr::Ident(n, _) = l {
                        let sn = safe_ident(n);
                        if cands.contains(&sn) {
                            tainted.insert(sn);
                        }
                    } else {
                        scan_expr_taint(l, cands, tainted);
                    }
                }
                for r in rhs {
                    scan_expr_taint(r, cands, tainted);
                }
            }
            Stmt::IncDec(e, _, _) | Stmt::Expr(e, _) | Stmt::Defer(e, _) | Stmt::Go(e, _) => {
                scan_expr_taint(e, cands, tainted);
            }
            Stmt::If {
                init,
                cond,
                then_body,
                else_body,
                ..
            } => {
                if let Some(i) = init {
                    scan_tainted_ptrs(std::slice::from_ref(i.as_ref()), cands, tainted);
                }
                scan_expr_taint(cond, cands, tainted);
                scan_tainted_ptrs(then_body, cands, tainted);
                scan_tainted_ptrs(else_body, cands, tainted);
            }
            Stmt::For {
                init,
                cond,
                post,
                body,
                ..
            } => {
                if let Some(i) = init {
                    scan_tainted_ptrs(std::slice::from_ref(i.as_ref()), cands, tainted);
                }
                if let Some(c) = cond {
                    scan_expr_taint(c, cands, tainted);
                }
                if let Some(p) = post {
                    scan_tainted_ptrs(std::slice::from_ref(p.as_ref()), cands, tainted);
                }
                scan_tainted_ptrs(body, cands, tainted);
            }
            Stmt::ForRange { expr, body, .. } => {
                scan_expr_taint(expr, cands, tainted);
                scan_tainted_ptrs(body, cands, tainted);
            }
            Stmt::Switch {
                init, tag, cases, ..
            } => {
                if let Some(i) = init {
                    scan_tainted_ptrs(std::slice::from_ref(i.as_ref()), cands, tainted);
                }
                if let Some(t) = tag {
                    scan_expr_taint(t, cands, tainted);
                }
                for c in cases {
                    for e in &c.exprs {
                        scan_expr_taint(e, cands, tainted);
                    }
                    scan_tainted_ptrs(&c.body, cands, tainted);
                }
            }
            Stmt::Return(exprs, _) => {
                for e in exprs {
                    scan_expr_taint(e, cands, tainted);
                }
            }
            Stmt::Block(b, _) => scan_tainted_ptrs(b, cands, tainted),
            _ => {}
        }
    }
}

fn scan_expr_taint(e: &Expr, cands: &BTreeSet<String>, tainted: &mut BTreeSet<String>) {
    match e {
        Expr::Binary("==" | "!=", l, r, _) => {
            let l_nil = matches!(l.as_ref(), Expr::Ident(n, _) if n == "nil");
            let r_nil = matches!(r.as_ref(), Expr::Ident(n, _) if n == "nil");
            if l_nil {
                if let Expr::Ident(n, _) = r.as_ref() {
                    let sn = safe_ident(n);
                    if cands.contains(&sn) {
                        tainted.insert(sn);
                    }
                }
            } else if r_nil {
                if let Expr::Ident(n, _) = l.as_ref() {
                    let sn = safe_ident(n);
                    if cands.contains(&sn) {
                        tainted.insert(sn);
                    }
                }
            }
            scan_expr_taint(l, cands, tainted);
            scan_expr_taint(r, cands, tainted);
        }
        Expr::Binary(_, l, r, _) => {
            scan_expr_taint(l, cands, tainted);
            scan_expr_taint(r, cands, tainted);
        }
        Expr::Unary("&", inner, _) => {
            if let Expr::Ident(n, _) = inner.as_ref() {
                let sn = safe_ident(n);
                if cands.contains(&sn) {
                    tainted.insert(sn);
                }
            }
            scan_expr_taint(inner, cands, tainted);
        }
        Expr::Unary(_, inner, _) | Expr::TypeAssert(inner, _, _) => {
            scan_expr_taint(inner, cands, tainted);
        }
        Expr::Selector(base, _, _) => scan_expr_taint(base, cands, tainted),
        Expr::Index(base, idx, _) => {
            scan_expr_taint(base, cands, tainted);
            scan_expr_taint(idx, cands, tainted);
        }
        Expr::Slice(base, lo, hi, _, _) => {
            scan_expr_taint(base, cands, tainted);
            if let Some(l) = lo {
                scan_expr_taint(l, cands, tainted);
            }
            if let Some(h) = hi {
                scan_expr_taint(h, cands, tainted);
            }
        }
        Expr::Call(callee, args, _) => {
            if matches!(callee.as_ref(), Expr::Selector(b, _, _) if matches!(b.as_ref(), Expr::Ident(p, _) if p == "unsafe"))
            {
                for a in args {
                    if let Expr::Ident(n, _) = a {
                        let sn = safe_ident(n);
                        if cands.contains(&sn) {
                            tainted.insert(sn);
                        }
                    }
                }
            }
            scan_expr_taint(callee, cands, tainted);
            for a in args {
                scan_expr_taint(a, cands, tainted);
            }
        }
        Expr::CompositeLit { elems, .. } => {
            for (k, v) in elems {
                if let Some(ke) = k {
                    scan_expr_taint(ke, cands, tainted);
                }
                scan_expr_taint(v, cands, tainted);
            }
        }
        Expr::FuncLit { body, .. } => scan_tainted_ptrs(body, cands, tainted),
        _ => {}
    }
}

/// Checks whether a package-level `var` is genuinely read-only (never assigned or mutated).
pub(super) fn read_only_globals(file: &GoFile) -> BTreeSet<String> {
    let mut written = BTreeSet::new();
    for d in &file.decls {
        if let super::Decl::Func(f) = d {
            if let Some(body) = &f.body {
                super::collect_mut_targets(body, &mut written);
            }
        }
    }
    file.decls
        .iter()
        .filter_map(|d| {
            let super::Decl::Var { name, init: Some(_), .. } = d else {
                return None;
            };
            let local = safe_ident(name);
            (name.starts_with(char::is_lowercase) && !written.contains(&local)).then_some(local)
        })
        .collect()
}

/// Helper to check whether a Go file uses `reflect`.
pub(super) fn uses_reflect(file: &GoFile) -> bool {
    file.imports.iter().any(|(_, path, _)| path == "reflect")
}

/// Returns true if a Go function signature contains any `interface{}` / `any` type.
pub(super) fn is_empty_interface(ty: &GoType) -> bool {
    match ty {
        GoType::Named(n) => n == "any",
        GoType::Interface(ms) => ms.is_empty(),
        _ => false,
    }
}

/// Checks whether a Go function body contains a call referencing `reflect.`.
pub(super) fn body_uses_reflect(stmts: &[Stmt]) -> bool {
    fn in_expr(e: &Expr) -> bool {
        match e {
            Expr::Selector(b, _, _) => {
                matches!(b.as_ref(), Expr::Ident(n, _) if n == "reflect") || in_expr(b)
            }
            Expr::Binary(_, l, r, _) => in_expr(l) || in_expr(r),
            Expr::Unary(_, x, _) | Expr::TypeAssert(x, _, _) => in_expr(x),
            Expr::Index(b, i, _) => in_expr(b) || in_expr(i),
            Expr::Slice(b, lo, hi, _, _) => {
                in_expr(b) || lo.as_deref().is_some_and(in_expr) || hi.as_deref().is_some_and(in_expr)
            }
            Expr::Call(c, args, _) => in_expr(c) || args.iter().any(in_expr),
            Expr::CompositeLit { elems, .. } => {
                elems.iter().any(|(k, v)| k.as_ref().is_some_and(in_expr) || in_expr(v))
            }
            Expr::FuncLit { body, .. } => body_uses_reflect(body),
            _ => false,
        }
    }
    stmts.iter().any(|st| match st {
        Stmt::ShortVar(_, rhs, _) | Stmt::Return(rhs, _) => rhs.iter().any(in_expr),
        Stmt::Var(specs) => specs.iter().any(|s| s.values.iter().any(in_expr)),
        Stmt::Assign { lhs, rhs, .. } => lhs.iter().any(in_expr) || rhs.iter().any(in_expr),
        Stmt::IncDec(e, _, _) | Stmt::Expr(e, _) | Stmt::Defer(e, _) | Stmt::Go(e, _) => in_expr(e),
        Stmt::If { init, cond, then_body, else_body, .. } => {
            init.as_deref().is_some_and(|s| body_uses_reflect(std::slice::from_ref(s)))
                || in_expr(cond)
                || body_uses_reflect(then_body)
                || body_uses_reflect(else_body)
        }
        Stmt::For { init, cond, post, body, .. } => {
            init.as_deref().is_some_and(|s| body_uses_reflect(std::slice::from_ref(s)))
                || cond.as_ref().is_some_and(in_expr)
                || post.as_deref().is_some_and(|s| body_uses_reflect(std::slice::from_ref(s)))
                || body_uses_reflect(body)
        }
        Stmt::ForRange { expr, body, .. } => in_expr(expr) || body_uses_reflect(body),
        Stmt::Switch { init, tag, cases, .. } => {
            init.as_deref().is_some_and(|s| body_uses_reflect(std::slice::from_ref(s)))
                || tag.as_ref().is_some_and(in_expr)
                || cases.iter().any(|c| c.exprs.iter().any(in_expr) || body_uses_reflect(&c.body))
        }
        Stmt::Block(b, _) => body_uses_reflect(b),
        _ => false,
    })
}

/// Checks if a parameter type references `reflect.`.
pub(super) fn ty_uses_reflect(ty: &GoType) -> bool {
    match ty {
        GoType::Named(n) => n.starts_with("reflect."),
        GoType::Ptr(i) | GoType::Slice(i) | GoType::Array(_, i) | GoType::Chan(i) | GoType::Variadic(i) => {
            ty_uses_reflect(i)
        }
        GoType::Map(k, v) => ty_uses_reflect(k) || ty_uses_reflect(v),
        GoType::Func(ps, rs) => ps.iter().chain(rs).any(ty_uses_reflect),
        GoType::Struct(fs) => fs.iter().any(|(_, t)| ty_uses_reflect(t)),
        GoType::Interface(ms) => ms.iter().any(|(_, m)| {
            m.as_ref()
                .is_some_and(|sig| sig.params.iter().chain(&sig.results).any(ty_uses_reflect))
        }),
    }
}

/// Checks whether a Go `TypeAssert` emits a real `_GoAny` match using `GoCtx`.
impl GoCtx {
    pub(super) fn emit_type_assert_expr(&mut self, inner: &Expr, ty_name: &str, line: usize) -> String {
        if matches!(ty_name.trim(), "any" | "interface{}") {
            self.go_any_variants.insert("Nil".to_owned(), "()".to_owned());
            let inner_s = self.render_expr(inner, None);
            return format!(
                "match {inner_s} {{ _GoAny.Nil => {{ assert false, \"interface conversion: nil\"; _GoAny.Nil }}, _go_av => _go_av }}"
            );
        }
        if let Some((tag, slime_ty)) = concrete_variant(
            ty_name,
            &self.known_types,
            &self.concrete_traits,
            &self.cur_type_params,
        ) {
            self.go_any_variants.insert(tag.clone(), slime_ty.clone());
            let inner_s = self.render_expr(inner, None);
            if tag == "Nil" {
                return format!("match {inner_s} {{ _GoAny.Nil => (), _ => {{ assert false, \"interface conversion\"; () }} }}");
            }
            let zero = super::go_default_value(&slime_ty);
            return format!(
                "match {inner_s} {{ _GoAny.{tag}(_go_av) => _go_av, _ => {{ assert false, \"interface conversion\"; {zero} }} }}"
            );
        }
        self.em
            .diag("M_GO_TYPE_ASSERT", line, format!("Go type assertion `.({ty_name})` requires enum match"));
        self.render_expr(inner, None)
    }

    pub(super) fn emit_type_assert_ok(
        &mut self,
        names: &[String],
        declared: &[bool],
        temps: &[String],
        inner: &Expr,
        ty_name: &str,
        line: usize,
    ) {
        if matches!(ty_name.trim(), "any" | "interface{}") {
            self.go_any_variants.insert("Nil".to_owned(), "()".to_owned());
            let inner_s = self.render_expr(inner, None);
            self.em.writeln(&format!(
                "let ({}, {}) = match {inner_s} {{ _GoAny.Nil => (_GoAny.Nil, false), _go_av => (_go_av, true) }}",
                temps[0], temps[1]
            ));
            for (i, (nm, ty)) in [(names[0].as_str(), "_GoAny"), (names[1].as_str(), "bool")]
                .into_iter()
                .enumerate()
            {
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
        if let Some((tag, slime_ty)) = concrete_variant(
            ty_name,
            &self.known_types,
            &self.concrete_traits,
            &self.cur_type_params,
        ) {
            self.go_any_variants.insert(tag.clone(), slime_ty.clone());
            let inner_s = self.render_expr(inner, None);
            let (match_arm, zero) = if tag == "Nil" {
                ("_GoAny.Nil => ((), true)".to_owned(), "()".to_owned())
            } else {
                (
                    format!("_GoAny.{tag}(_go_av) => (_go_av, true)"),
                    super::go_default_value(&slime_ty),
                )
            };
            self.em.writeln(&format!(
                "let ({}, {}) = match {inner_s} {{ {match_arm}, _ => ({zero}, false) }}",
                temps[0], temps[1]
            ));
            for (i, (nm, ty)) in [(names[0].as_str(), slime_ty.as_str()), (names[1].as_str(), "bool")]
                .into_iter()
                .enumerate()
            {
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
        self.em
            .diag("M_GO_TYPE_ASSERT", line, format!("Go type assertion `.({ty_name})` requires enum match"));
        let val = self.render_expr(inner, None);
        self.em.writeln(&format!("let ({}, {}) = ({val}, false)", temps[0], temps[1]));
        let mapped = map_short_type(ty_name);
        for (i, (nm, ty)) in [(names[0].as_str(), mapped.as_str()), (names[1].as_str(), "bool")]
            .into_iter()
            .enumerate()
        {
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
    }

    pub(super) fn emit_type_switch(
        &mut self,
        tag: &Expr,
        type_bind: Option<&str>,
        cases: &[super::super::ast::SwitchCase],
        line: usize,
    ) -> bool {
        let scrutinee = match tag {
            Expr::TypeAssert(inner, _, _) => inner.as_ref(),
            other => other,
        };
        let mut resolved_cases: Vec<Vec<(String, String)>> = Vec::with_capacity(cases.len());
        for case in cases {
            if case.exprs.is_empty() {
                resolved_cases.push(Vec::new());
                continue;
            }
            let mut vars = Vec::with_capacity(case.exprs.len());
            for e in &case.exprs {
                let Some(tname) = expr_as_type_name(e) else {
                    return false;
                };
                let Some(v) = concrete_variant(
                    &tname,
                    &self.known_types,
                    &self.concrete_traits,
                    &self.cur_type_params,
                ) else {
                    return false;
                };
                vars.push(v);
            }
            resolved_cases.push(vars);
        }
        // Register variants only after every case resolved concretely.
        for vars in &resolved_cases {
            for (vtag, vty) in vars {
                self.go_any_variants.insert(vtag.clone(), vty.clone());
            }
        }
        let ts = self.render_expr(scrutinee, None);
        let bind_name = type_bind.filter(|n| *n != "_").map(safe_ident);
        self.em.writeln(&format!("match {ts} {{"));
        self.em.indent += 1;
        let mut has_default = false;
        for (case, vars) in cases.iter().zip(resolved_cases.iter()) {
            if vars.is_empty() {
                has_default = true;
                self.em.writeln("_ => {");
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                if let Some(bn) = &bind_name {
                    self.bind_local(bn, "_GoAny".to_owned());
                    self.em.writeln(&format!("let {bn} = {ts}"));
                }
                self.emit_stmts(&case.body);
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("},");
                continue;
            }
            if vars.len() == 1 {
                let (vtag, vty) = &vars[0];
                if vty == "()" {
                    self.em.writeln(&format!("_GoAny.{vtag} => {{"));
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    if let Some(bn) = &bind_name {
                        self.bind_local(bn, "_GoAny".to_owned());
                        self.em.writeln(&format!("let {bn} = _GoAny.Nil"));
                    }
                    self.emit_stmts(&case.body);
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("},");
                } else {
                    let pat_var = bind_name.as_deref().unwrap_or("_");
                    self.em.writeln(&format!("_GoAny.{vtag}({pat_var}) => {{"));
                    self.em.indent += 1;
                    self.local_types.push(BTreeMap::new());
                    if let Some(bn) = &bind_name {
                        self.bind_local(bn, vty.clone());
                    }
                    self.emit_stmts(&case.body);
                    self.local_types.pop();
                    self.em.indent -= 1;
                    self.em.writeln("},");
                }
            } else {
                // Multi-type case: bind matches `_GoAny` (Go spec).
                let pat = vars
                    .iter()
                    .map(|(vtag, vty)| {
                        if vty == "()" {
                            format!("_GoAny.{vtag}")
                        } else {
                            format!("_GoAny.{vtag}(_)")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                self.em.writeln(&format!("{pat} => {{"));
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                if let Some(bn) = &bind_name {
                    self.bind_local(bn, "_GoAny".to_owned());
                    self.em.writeln(&format!("let {bn} = {ts}"));
                }
                self.emit_stmts(&case.body);
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("},");
            }
        }
        if !has_default {
            self.em.writeln("_ => {},");
        }
        let _ = line;
        self.em.indent -= 1;
        self.em.writeln("}");
        true
    }
}

/// Checks if a method signature matches Go `(T, error)` or `error` or `<= 1` concrete result.
pub(super) fn is_concrete_interface_sig(
    methods: &[(String, Option<super::super::ast::InterfaceMethod>)],
) -> bool {
    !methods.is_empty()
        && methods.iter().all(|(_, sig)| {
            sig.as_ref().is_some_and(|m| {
                (m.results.len() <= 1 || super::is_error_pair(&m.results.iter().cloned().map(|ty| super::super::ast::Field { name: String::new(), ty }).collect::<Vec<_>>()))
                    && m.params.iter().chain(m.results.iter()).all(|t| {
                        let mapped = map_go_type(t);
                        (mapped != "Any" || matches!(t, GoType::Named(n) if n == "error"))
                            && !matches!(t, GoType::Chan(_))
                    })
            })
        })
}
