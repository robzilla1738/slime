//! Rust type, path, and generics translation into valid Slime surface syntax.

use crate::keywords::{escape_ident, escape_path_seg};
use syn::{
    GenericArgument, GenericParam, Generics, Path, PathArguments, ReturnType, TraitBound, Type,
    TypeParamBound, WhereClause, WherePredicate,
};

/// Result of translating a Rust type expression into Slime.
#[derive(Clone, Debug)]
pub struct MappedType {
    /// Slime type text.
    pub text: String,
    /// Optional non-blocking review code if the type lost information or needs Slime support.
    pub note: Option<(&'static str, String)>,
}

impl MappedType {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            note: None,
        }
    }

    fn flagged(text: impl Into<String>, code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            note: Some((code, msg.into())),
        }
    }
}

/// Converts a Rust `syn::Type` to its closest idiomatic Slime representation.
pub fn translate_type(ty: &Type, self_ty_name: Option<&str>) -> MappedType {
    match ty {
        Type::Path(tp) => {
            if let Some(qself) = &tp.qself {
                let inner = match qself.ty.as_ref() {
                    Type::Slice(_) | Type::Array(_) => "Vec".to_owned(),
                    Type::Infer(_) => "Self".to_owned(),
                    _ => {
                        let raw = translate_type(&qself.ty, self_ty_name).text;
                        strip_generic_args(&raw).to_owned()
                    }
                };
                let rest: Vec<String> = tp
                    .path
                    .segments
                    .iter()
                    .skip(qself.position)
                    .map(|s| escape_path_seg(&s.ident.to_string()))
                    .collect();
                let joined = if rest.is_empty() {
                    inner
                } else {
                    format!("{inner}.{}", rest.join("."))
                };
                return MappedType::flagged(joined, "M_QUALIFIED_PATH", "associated type projection may need manual alias");
            }
            translate_type_path(&tp.path, self_ty_name)
        }
        Type::Reference(tr) => {
            match tr.elem.as_ref() {
                Type::Path(tp) if tp.path.is_ident("str") => MappedType::ok("str"),
                Type::Slice(ts) => {
                    let elem = translate_type(&ts.elem, self_ty_name);
                    MappedType {
                        text: format!("[{}]", elem.text),
                        note: elem.note,
                    }
                }
                Type::TraitObject(to) => {
                    let bounds = format_trait_bounds(&to.bounds, self_ty_name);
                    MappedType::flagged(
                        format!("dyn {bounds}"),
                        "M_DYN_TRAIT",
                        "borrowed trait object reference translated to `dyn`",
                    )
                }
                other => {
                    // Slime passes borrowed non-Copy structs by read/`mut` mode on parameters.
                    translate_type(other, self_ty_name)
                }
            }
        }
        Type::Slice(ts) => {
            let elem = translate_type(&ts.elem, self_ty_name);
            MappedType {
                text: format!("[{}]", elem.text),
                note: elem.note,
            }
        }
        Type::Array(ta) => {
            let elem = translate_type(&ta.elem, self_ty_name);
            let len = crate::emit_expr::render_simple_expr(&ta.len, self_ty_name);
            MappedType {
                text: format!("[{}; {len}]", elem.text),
                note: elem.note,
            }
        }
        Type::Tuple(tt) => {
            if tt.elems.is_empty() {
                return MappedType::ok("()");
            }
            let mut parts = Vec::with_capacity(tt.elems.len());
            let mut note = None;
            for el in &tt.elems {
                let m = translate_type(el, self_ty_name);
                if note.is_none() {
                    note = m.note;
                }
                parts.push(m.text);
            }
            MappedType {
                text: format!("({})", parts.join(", ")),
                note,
            }
        }
        Type::BareFn(bf) => {
            let inputs: Vec<String> = bf
                .inputs
                .iter()
                .map(|arg| translate_type(&arg.ty, self_ty_name).text)
                .collect();
            let ret = match &bf.output {
                ReturnType::Default => String::new(),
                ReturnType::Type(_, rty) => format!(" -> {}", translate_type(rty, self_ty_name).text),
            };
            MappedType::ok(format!("fn({}){ret}", inputs.join(", ")))
        }
        Type::Ptr(tp) => {
            let elem = translate_type(&tp.elem, self_ty_name);
            let wrapper = if tp.mutability.is_some() { "MutPtr" } else { "Ptr" };
            MappedType::flagged(
                format!("{wrapper}<{}>", elem.text),
                "M_RAW_PTR",
                "raw pointer requires `trusted = true` package boundary",
            )
        }
        Type::ImplTrait(it) => {
            let bounds = format_trait_bounds(&it.bounds, self_ty_name);
            let rendered = if bounds.is_empty() {
                "()".to_owned()
            } else if bounds.contains(" + ") {
                let primary = bounds.split(" + ").next().unwrap_or("()");
                format!("{primary} /* + {} */", bounds.strip_prefix(primary).unwrap_or("").trim_start_matches(" + "))
            } else {
                bounds.clone()
            };
            MappedType::flagged(
                rendered,
                "M_IMPL_TRAIT",
                format!("`impl {bounds}` may require an explicit generic parameter or `Iter<T>`"),
            )
        }
        Type::TraitObject(to) => {
            let bounds = format_trait_bounds(&to.bounds, self_ty_name);
            MappedType::flagged(
                format!("dyn {bounds}"),
                "M_DYN_TRAIT",
                "trait object translated to `dyn`",
            )
        }
        Type::Infer(_) => MappedType::ok("_"),
        Type::Never(_) => MappedType::flagged("()", "M_NEVER_TYPE", "diverging `!` type mapped to `()`"),
        Type::Paren(p) => translate_type(&p.elem, self_ty_name),
        Type::Group(g) => translate_type(&g.elem, self_ty_name),
        _ => MappedType::flagged("()", "M_UNSUPPORTED_TYPE", "untranslated Rust type form"),
    }
}

/// Converts a Rust type `Path` (such as a trait ref in `impl Trait<T> for U`) to Slime type syntax.
pub fn translate_type_path(path: &Path, self_ty_name: Option<&str>) -> MappedType {
    let segs: Vec<&syn::PathSegment> = path.segments.iter().collect();
    if segs.is_empty() {
        return MappedType::ok("()");
    }
    let last = segs[segs.len() - 1];
    let last_name = last.ident.to_string();

    // Normalize standard library wrapper names directly to Slime built-ins.
    if is_std_or_bare_prefix(&segs) {
        match last_name.as_str() {
            "Self" => {
                if let Some(target) = self_ty_name {
                    return MappedType::ok(target);
                }
                return MappedType::ok("Self");
            }
            "HashMap" | "BTreeMap" | "IndexMap" | "FxHashMap" => {
                let args = translate_path_args(&last.arguments, self_ty_name, true);
                return MappedType {
                    text: format!("Map{}", args.0),
                    note: args.1,
                };
            }
            "HashSet" | "BTreeSet" | "IndexSet" | "FxHashSet" => {
                let args = translate_path_args(&last.arguments, self_ty_name, true);
                return MappedType {
                    text: format!("Set{}", args.0),
                    note: args.1,
                };
            }
            "Cow" => {
                let args = extract_type_args(&last.arguments, self_ty_name);
                if let Some(first) = args.first() {
                    if first == "str" {
                        return MappedType::ok("str");
                    }
                    return MappedType::ok(first.clone());
                }
                return MappedType::flagged("String", "M_COW_TYPE", "`Cow` simplified to `String`");
            }
            "Rc" | "Arc" => {
                let args = translate_path_args(&last.arguments, self_ty_name, true);
                return MappedType::flagged(
                    format!("Box{}", args.0),
                    "M_SHARED_PTR",
                    format!("`{last_name}<T>` translated to `Box<T>`; verify sharing semantics"),
                );
            }
            "Mutex" | "RwLock" => {
                let args = translate_path_args(&last.arguments, self_ty_name, true);
                return MappedType::flagged(
                    format!("Lock{}", args.0),
                    "M_SYNC_WRAPPER",
                    format!("`{last_name}<T>` mapped to `Lock<T>`"),
                );
            }
            "str" => return MappedType::ok("str"),
            "Vec" | "Option" | "Result" | "Box" | "String" | "Weak" => {
                let (args, note) = translate_path_args(&last.arguments, self_ty_name, true);
                return MappedType {
                    text: format!("{last_name}{args}"),
                    note,
                };
            }
            _ => {}
        }
    }

    let mut rendered_segs = Vec::with_capacity(segs.len());
    let mut note = None;
    for (idx, seg) in segs.iter().enumerate() {
        let name = seg.ident.to_string();
        if idx == 0 && name == "self" && segs.len() > 1 {
            continue;
        }
        let escaped = if name == "Self" {
            match self_ty_name {
                Some(s) if idx + 1 < segs.len() && s.starts_with('[') => "Vec".to_owned(),
                Some(s) if idx + 1 < segs.len() && s.starts_with('(') => "Self".to_owned(),
                Some(s) => s.to_owned(),
                None => "Self".to_owned(),
            }
        } else {
            escape_path_seg(&name)
        };
        let (args, arg_note) = translate_path_args(&seg.arguments, self_ty_name, true);
        if note.is_none() {
            note = arg_note;
        }
        rendered_segs.push(format!("{escaped}{args}"));
    }
    MappedType {
        text: rendered_segs.join("."),
        note,
    }
}

/// Returns true for bare type names or `std::...`/`core::...`/`alloc::...`/`collections::...` paths.
pub fn is_std_or_bare_prefix(segs: &[&syn::PathSegment]) -> bool {
    if segs.len() == 1 {
        return true;
    }
    matches!(
        segs[0].ident.to_string().as_str(),
        "std" | "core" | "alloc" | "indexmap" | "hashbrown" | "rustc_hash" | "fxhash"
    )
}

fn extract_type_args(args: &PathArguments, self_ty_name: Option<&str>) -> Vec<String> {
    let PathArguments::AngleBracketed(ab) = args else {
        return Vec::new();
    };
    ab.args
        .iter()
        .filter_map(|arg| match arg {
            GenericArgument::Type(ty) => Some(translate_type(ty, self_ty_name).text),
            _ => None,
        })
        .collect()
}

/// Translates `<...>` generic arguments (dropping lifetimes which become `from` / `view`).
pub fn translate_path_args(
    args: &PathArguments,
    self_ty_name: Option<&str>,
    is_type_pos: bool,
) -> (String, Option<(&'static str, String)>) {
    match args {
        PathArguments::None => (String::new(), None),
        PathArguments::AngleBracketed(ab) => {
            let mut items = Vec::new();
            let mut note = None;
            for arg in &ab.args {
                match arg {
                    GenericArgument::Lifetime(_) => {}
                    GenericArgument::Type(ty) => {
                        let m = translate_type(ty, self_ty_name);
                        if note.is_none() {
                            note = m.note;
                        }
                        items.push(m.text);
                    }
                    GenericArgument::Const(expr) => {
                        items.push(crate::emit_expr::render_simple_expr(expr, self_ty_name));
                    }
                    GenericArgument::AssocType(assoc) => {
                        let m = translate_type(&assoc.ty, self_ty_name);
                        if note.is_none() {
                            note = Some(("M_ASSOC_TYPE_BOUND", format!("associated type binding `{}`", assoc.ident)));
                        }
                        items.push(m.text);
                    }
                    _ => {
                        if note.is_none() {
                            note = Some(("M_GENERIC_ARG", "unsupported generic argument form".to_owned()));
                        }
                    }
                }
            }
            if items.is_empty() {
                (String::new(), note)
            } else if is_type_pos {
                let joined = items.join(", ");
                if joined.ends_with('>') {
                    (format!("<{joined} >"), note)
                } else {
                    (format!("<{joined}>"), note)
                }
            } else {
                let joined = items.join(", ");
                if joined.ends_with('>') {
                    (format!(".<{joined} >"), note)
                } else {
                    (format!(".<{joined}>"), note)
                }
            }
        }
        PathArguments::Parenthesized(p) => {
            let inputs: Vec<String> = p
                .inputs
                .iter()
                .map(|ty| translate_type(ty, self_ty_name).text)
                .collect();
            let ret = match &p.output {
                ReturnType::Default => String::new(),
                ReturnType::Type(_, ty) => format!(" -> {}", translate_type(ty, self_ty_name).text),
            };
            (format!("({}){ret}", inputs.join(", ")), None)
        }
    }
}

/// Formats a Rust `Generics` parameter list for Slime (omitting lifetimes).
pub fn translate_generic_params(generics: &Generics, self_ty_name: Option<&str>) -> String {
    let mut parts = Vec::new();
    for gp in &generics.params {
        match gp {
            GenericParam::Lifetime(_) => {}
            GenericParam::Type(tp) => {
                let name = escape_ident(&tp.ident.to_string());
                let bounds = format_trait_bounds(&tp.bounds, self_ty_name);
                if bounds.is_empty() {
                    parts.push(name);
                } else {
                    parts.push(format!("{name}: {bounds}"));
                }
            }
            GenericParam::Const(cp) => {
                let name = escape_ident(&cp.ident.to_string());
                let ty = translate_type(&cp.ty, self_ty_name).text;
                parts.push(format!("const {name}: {ty}"));
            }
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("<{}>", parts.join(", "))
    }
}

/// Formats a Rust `where` clause for Slime (dropping lifetime predicates).
pub fn translate_where_clause(wc: Option<&WhereClause>, self_ty_name: Option<&str>) -> String {
    let Some(wc) = wc else {
        return String::new();
    };
    let mut preds = Vec::new();
    for pred in &wc.predicates {
        if let WherePredicate::Type(pt) = pred {
            let ty = translate_type(&pt.bounded_ty, self_ty_name).text;
            let bounds = format_trait_bounds(&pt.bounds, self_ty_name);
            if !bounds.is_empty() {
                preds.push(format!("{ty}: {bounds}"));
            }
        }
    }
    if preds.is_empty() {
        String::new()
    } else {
        format!(" where {}", preds.join(", "))
    }
}

/// Formats trait bounds separated by ` + `, omitting lifetime bounds (`'a`, `'static`).
pub fn format_trait_bounds(
    bounds: &syn::punctuated::Punctuated<TypeParamBound, syn::Token![+]>,
    self_ty_name: Option<&str>,
) -> String {
    let mut out = Vec::new();
    for b in bounds {
        if let TypeParamBound::Trait(TraitBound { path, .. }) = b {
            let segs: Vec<&syn::PathSegment> = path.segments.iter().collect();
            if let Some(last) = segs.last() {
                let n = last.ident.to_string();
                if matches!(n.as_str(), "Sized" | "Send" | "Sync" | "Unpin" | "Copy") {
                    continue;
                }
            }
            out.push(translate_type_path(path, self_ty_name).text);
        }
    }
    out.join(" + ")
}

/// Strips trailing generic arguments (`Foo<T>` -> `Foo`) for use in expression positions.
pub fn strip_generic_args(ty: &str) -> &str {
    let trimmed = ty.trim();
    if trimmed.starts_with('(') || trimmed.starts_with('[') {
        return trimmed;
    }
    trimmed.split('<').next().unwrap_or(trimmed).trim()
}

/// Translates a Rust expression path (`::` -> `.`, normalizes `Option::Some`/`None`/`Result::Ok`/`Err`).
pub fn translate_expr_path(path: &Path, self_ty_name: Option<&str>) -> (String, Option<(&'static str, String)>) {
    let bare_self = self_ty_name.map(strip_generic_args);
    let segs: Vec<&syn::PathSegment> = path.segments.iter().collect();
    if segs.is_empty() {
        return (String::new(), None);
    }

    // Bare or std/type-qualified Option/Result constructors become bare Slime constructors.
    if is_std_or_bare_prefix(&segs)
        || (segs.len() == 2
            && matches!(
                segs[0].ident.to_string().as_str(),
                "Option" | "Result" | "HashMap" | "BTreeMap" | "IndexMap" | "HashSet" | "BTreeSet" | "IndexSet"
            ))
    {
        let last = segs[segs.len() - 1].ident.to_string();
        let prev = if segs.len() >= 2 {
            segs[segs.len() - 2].ident.to_string()
        } else {
            String::new()
        };
        if (prev == "Option" || prev.is_empty()) && matches!(last.as_str(), "Some" | "None") {
            return (last, None);
        }
        if (prev == "Result" || prev.is_empty()) && matches!(last.as_str(), "Ok" | "Err") {
            return (last, None);
        }
        if prev == "HashMap" || prev == "BTreeMap" || prev == "IndexMap" {
            return (format!("Map.{}", escape_path_seg(&last)), None);
        }
        if prev == "HashSet" || prev == "BTreeSet" || prev == "IndexSet" {
            return (format!("Set.{}", escape_path_seg(&last)), None);
        }
    }

    let mut out = Vec::with_capacity(segs.len());
    let mut note = None;
    for (idx, seg) in segs.iter().enumerate() {
        let name = seg.ident.to_string();
        if idx == 0 && name == "self" && segs.len() > 1 {
            continue;
        }
        if idx == 0 && segs.len() > 1 && matches!(name.as_str(), "std" | "core" | "alloc") {
            continue;
        }
        let escaped = if name == "Self" {
            bare_self.unwrap_or("Self").to_owned()
        } else {
            escape_path_seg(&name)
        };
        let (args, arg_note) = translate_path_args(&seg.arguments, self_ty_name, false);
        if note.is_none() {
            note = arg_note;
        }
        out.push(format!("{escaped}{args}"));
    }
    (out.join("."), note)
}
