//! Typed, hygienic `@derive_fn` expander and origin/size reporter (`L08`).
//!
//! Runs user-defined `@derive_fn fn name(info: TypeInfo) -> Items` purely on
//! [`slime_vm::Vm`] inside the compiler with zero ambient FS/clock/network,
//! strict depth/step/memory/output budgets, finite recursion traces,
//! deterministic declaration ordering, SHA-256 content-addressed caching,
//! hygienic local renaming, and declaration-blaming diagnostic remapping.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_check::PointerWidth;
use slime_diagnostics::{Diagnostic, FileId, Span};
use slime_hir::{HirModule, HirVariantKind};
use slime_mir::ops::ComptimeStats;
use slime_syntax::ast::{Attribute, ExprKind, Item, ItemKind, Literal};
use slime_syntax::{format_source_with_edition, parse_with_edition, Edition};
use slime_vm::{ColumnData, Value};

use crate::comptime_eval::{
    comptime_error, decode_vm_string, eval_pure_mir, sha256_hex, ComptimeLimits,
};

/// Returns the pure Slime schema & typed item builder prelude, loaded ONLY when a source uses `@derive_fn`.
pub fn derive_prelude() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| slime_gpu::wgsl_embeds::gunzip_str(crate::lower_embeds::DERIVE_PRELUDE_GZ))
}

const BUILTIN_DERIVES: &[&str] = &["Clone", "PartialEq"];
const HYG_PREFIX: &str = "__slime_hyg__";

/// One entry mapping expanded output bytes back to the declaration that triggered it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedOrigin {
    /// Name of the `@derive_fn` invoked.
    pub derive_name: String,
    /// Name of the target struct or enum.
    pub target_type: String,
    /// Name of the generated item or method.
    pub generated_item: String,
    /// Declaration span of the target type.
    pub decl_span: Span,
    /// Span of the `@derive(...)` attribute.
    pub attr_span: Span,
    /// Optional offending/associated field name.
    pub field_name: Option<String>,
    /// Optional declaration span of `field_name`.
    pub field_span: Option<Span>,
    /// Inclusive byte start in expanded output.
    pub expanded_start: u32,
    /// Exclusive byte end in expanded output.
    pub expanded_end: u32,
    /// Expansion recursion depth (`0` for direct derives).
    pub depth: u32,
    /// VM steps spent running the derive function.
    pub steps: u64,
    /// Estimated peak memory bytes consumed.
    pub memory_bytes: u64,
    /// Formatted byte size of this generated item.
    pub output_bytes: u64,
    /// SHA-256 content-addressed cache key.
    pub cache_key: String,
    /// Whether the derive evaluation reused a cached result.
    pub cache_hit: bool,
}

/// Output of [`expand_source`] containing standalone formatted Slime source,
/// origin maps, and expansion size/cache counters.
#[derive(Clone, Debug)]
pub struct ExpandedSource {
    /// Expanded standalone Slime source text.
    pub source: String,
    /// True when at least one custom derive was processed.
    pub expanded: bool,
    /// Origin map entries for generated items.
    pub origins: Vec<ExpandedOrigin>,
    /// Aggregated expansion counters.
    pub stats: ComptimeStats,
    /// Target type field/variant names and declaration spans for blame resolution.
    pub target_fields: Vec<(String, Vec<(String, Span)>)>,
}

/// Fast byte check avoiding any parsing/allocation on ordinary files.
#[inline]
pub fn source_may_use_custom_derives(source: &str) -> bool {
    source.contains("@derive") || (source.contains("derive") && source.contains("fn"))
}

fn has_attr(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|a| a.name.name == name)
}

fn custom_derive_args(attrs: &[Attribute]) -> Vec<(String, Span)> {
    let mut out = Vec::new();
    for attr in attrs {
        if attr.name.name != "derive" {
            continue;
        }
        for arg in &attr.args {
            if let ExprKind::Path(path) = &arg.value.kind {
                if path.segments.len() == 1 {
                    let name = path.segments[0].ident.name.as_str();
                    if !BUILTIN_DERIVES.contains(&name) {
                        out.push((name.to_owned(), attr.span));
                    }
                }
            }
        }
    }
    out
}

#[inline(never)]
fn extract_source_no_custom_derives(source: &str, module: &slime_syntax::ast::Module) -> String {
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for item in &module.items {
        if matches!(item.kind, ItemKind::Fn(_)) && has_attr(&item.attrs, "derive_fn") {
            edits.push((item.span.start as usize, item.span.end as usize, String::new()));
            continue;
        }
        for attr in &item.attrs {
            if attr.name.name != "derive" {
                continue;
            }
            let keep: Vec<&str> = attr
                .args
                .iter()
                .filter_map(|a| match &a.value.kind {
                    ExprKind::Path(p) if p.segments.len() == 1 => {
                        let nm = p.segments[0].ident.name.as_str();
                        BUILTIN_DERIVES.contains(&nm).then_some(nm)
                    }
                    _ => None,
                })
                .collect();
            let repl = if keep.is_empty() {
                String::new()
            } else {
                format!("@derive({})", keep.join(", "))
            };
            edits.push((attr.span.start as usize, attr.span.end as usize, repl));
        }
    }
    apply_edits(source, &mut edits)
}

#[inline(never)]
fn apply_edits(source: &str, edits: &mut [(usize, usize, String)]) -> String {
    let mut i = 1;
    while i < edits.len() {
        let mut j = i;
        while j > 0 && (edits[j - 1].0, edits[j - 1].1) > (edits[j].0, edits[j].1) {
            edits.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    for (s, e, repl) in edits.iter() {
        if *s < cursor || *e > source.len() {
            continue;
        }
        out.push_str(&source[cursor..*s]);
        out.push_str(repl);
        cursor = *e;
    }
    out.push_str(&source[cursor..]);
    out
}

fn strip_custom_derives_from_source(source: &str, edition: Edition) -> String {
    let parsed = parse_with_edition(FileId(0), source, edition);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for item in &parsed.module.items {
        for attr in &item.attrs {
            if attr.name.name != "derive" {
                continue;
            }
            let keep: Vec<&str> = attr
                .args
                .iter()
                .filter_map(|a| match &a.value.kind {
                    ExprKind::Path(p) if p.segments.len() == 1 => {
                        let nm = p.segments[0].ident.name.as_str();
                        BUILTIN_DERIVES.contains(&nm).then_some(nm)
                    }
                    _ => None,
                })
                .collect();
            let repl = if keep.is_empty() {
                String::new()
            } else {
                format!("@derive({})", keep.join(", "))
            };
            edits.push((attr.span.start as usize, attr.span.end as usize, repl));
        }
    }
    apply_edits(source, &mut edits)
}

#[inline(never)]
fn collect_ident_refs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cur.push(ch);
        } else if !cur.is_empty() {
            if !out.contains(&cur) {
                out.push(cur.clone());
            }
            cur.clear();
        }
    }
    if !cur.is_empty() && !out.contains(&cur) {
        out.push(cur);
    }
    out
}

/// Builds the pure derive evaluation source: prelude + data declarations + `@derive_fn`
/// definitions + helper free functions transitively referenced by `@derive_fn`s
/// (omitting `main`, `test`, `impl`, and unrelated user functions so references to
/// generated methods never cause chicken-and-egg errors during expansion).
#[inline(never)]
fn build_derive_eval_base(source: &str, module: &slime_syntax::ast::Module) -> String {
    let prelude = derive_prelude();
    let mut base = String::with_capacity(prelude.len() + source.len() + 64);
    base.push_str(prelude);
    base.push('\n');
    let mut fn_spans: Vec<(String, (usize, usize))> = Vec::new();
    let mut keep_fns: Vec<String> = Vec::new();
    let mut queue: Vec<String> = Vec::new();
    for item in &module.items {
        if let ItemKind::Fn(f) = &item.kind {
            let s = item.span.start as usize;
            let e = item.span.end as usize;
            fn_spans.push((f.name.name.clone(), (s, e)));
            if has_attr(&item.attrs, "derive_fn") && !keep_fns.contains(&f.name.name) {
                keep_fns.push(f.name.name.clone());
                queue.push(f.name.name.clone());
            }
        }
    }
    while let Some(name) = queue.pop() {
        if let Some((_, &(s, e))) = fn_spans.iter().find(|(k, _)| k == &name).map(|(k, v)| (k, v)) {
            if let Some(body_txt) = source.get(s..e) {
                for tok in collect_ident_refs(body_txt) {
                    if fn_spans.iter().any(|(k, _)| k == &tok) && !keep_fns.contains(&tok) {
                        keep_fns.push(tok.clone());
                        queue.push(tok);
                    }
                }
            }
        }
    }
    let mut edits = Vec::new();
    for item in &module.items {
        match &item.kind {
            ItemKind::Test(_) | ItemKind::Impl(_) => {
                edits.push((item.span.start as usize, item.span.end as usize, String::new()));
            }
            ItemKind::Fn(f) if !keep_fns.contains(&f.name.name) => {
                edits.push((item.span.start as usize, item.span.end as usize, String::new()));
            }
            ItemKind::Fn(_) if has_attr(&item.attrs, "derive_fn") => {
                for attr in &item.attrs {
                    if attr.name.name == "derive_fn" {
                        edits.push((attr.span.start as usize, attr.span.end as usize, String::new()));
                    }
                }
            }
            _ => {
                for attr in &item.attrs {
                    if attr.name.name == "derive" {
                        let keep: Vec<&str> = attr
                            .args
                            .iter()
                            .filter_map(|a| match &a.value.kind {
                                ExprKind::Path(p) if p.segments.len() == 1 => {
                                    let nm = p.segments[0].ident.name.as_str();
                                    BUILTIN_DERIVES.contains(&nm).then_some(nm)
                                }
                                _ => None,
                            })
                            .collect();
                        let repl = if keep.is_empty() {
                            String::new()
                        } else {
                            format!("@derive({})", keep.join(", "))
                        };
                        edits.push((attr.span.start as usize, attr.span.end as usize, repl));
                    }
                }
            }
        }
    }
    base.push_str(&apply_edits(source, &mut edits));
    base
}

fn slime_str_lit(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn vec_str_expr(items: &[String]) -> String {
    if items.is_empty() {
        return "Vec.new()".to_owned();
    }
    let mut out = String::from("{ let mut _v = Vec.new()\n");
    for it in items {
        let _ = writeln!(out, "_v.push(String.from({}))", slime_str_lit(it));
    }
    out.push_str("_v }");
    out
}

fn collect_hir_attrs(attrs: &slime_hir::ValidatedAttrs) -> Vec<String> {
    let mut out = Vec::new();
    if attrs.is_copy { out.push("copy".to_owned()); }
    if attrs.is_linear { out.push("linear".to_owned()); }
    if attrs.is_world { out.push("world".to_owned()); }
    if attrs.is_no_alloc { out.push("no_alloc".to_owned()); }
    if attrs.is_fast_math { out.push("fast_math".to_owned()); }
    if attrs.is_on_cancel { out.push("on_cancel".to_owned()); }
    if attrs.is_uniform { out.push("uniform".to_owned()); }
    if let Some(loc) = attrs.location {
        out.push(format!("location({loc})"));
    }
    if let Some((g, b)) = attrs.binding {
        out.push(format!("binding({g}, {b})"));
    }
    for d in &attrs.derives {
        out.push(format!("derive({d})"));
    }
    out
}

fn collect_ast_attr_names(attrs: &[Attribute]) -> Vec<String> {
    let mut out = Vec::new();
    for attr in attrs {
        if attr.args.is_empty() {
            out.push(attr.name.name.clone());
        } else {
            let args: Vec<String> = attr
                .args
                .iter()
                .map(|a| match &a.value.kind {
                    ExprKind::Path(p) => p
                        .segments
                        .iter()
                        .map(|s| s.ident.name.as_str())
                        .collect::<Vec<_>>()
                        .join("."),
                    ExprKind::Literal(Literal::Int { text, .. }) => text.clone(),
                    ExprKind::Literal(Literal::String(s)) => s.clone(),
                    _ => "?".to_owned(),
                })
                .collect();
            out.push(format!("{}({})", attr.name.name, args.join(", ")));
        }
    }
    out
}

fn field_info_expr(
    hir: &HirModule,
    name: &str,
    index: usize,
    fty: &slime_check::Ty,
    is_pub: bool,
    attrs: &[String],
    fl: &crate::comptime_eval::FieldLayoutInfo,
) -> String {
    let ty_name = fty.display(hir);
    let (element_ty, key_ty) = match fty {
        slime_check::Ty::VecList(t)
        | slime_check::Ty::Option(t)
        | slime_check::Ty::Array(t, _)
        | slime_check::Ty::Slice(t) => (t.display(hir), String::new()),
        slime_check::Ty::Map(k, v) => (v.display(hir), k.display(hir)),
        _ => (String::new(), String::new()),
    };
    let (is_struct, is_enum) = match fty {
        slime_check::Ty::Named(fd, _) => (
            hir.structs.contains_key(fd),
            hir.enums.contains_key(fd),
        ),
        _ => (false, false),
    };
    format!(
        "FieldInfo {{ name: String.from({}), ty: String.from({}), element_ty: String.from({}), key_ty: String.from({}), index: {index}usize, offset: {}usize, size: {}usize, align: {}usize, gpu_offset: {}usize, gpu_size: {}usize, gpu_align: {}usize, is_pub: {is_pub}, is_copy: {}, is_struct: {is_struct}, is_enum: {is_enum}, is_option: {}, is_vector: {}, is_array: {}, is_map: {}, attrs: {} }}",
        slime_str_lit(name),
        slime_str_lit(&ty_name),
        slime_str_lit(&element_ty),
        slime_str_lit(&key_ty),
        fl.offset,
        fl.size,
        fl.align,
        fl.gpu_offset,
        fl.gpu_size,
        fl.gpu_align,
        fty.is_copy(hir),
        matches!(fty, slime_check::Ty::Option(_)),
        matches!(fty, slime_check::Ty::VecList(_)),
        matches!(fty, slime_check::Ty::Array(..)),
        matches!(fty, slime_check::Ty::Map(..)),
        vec_str_expr(attrs),
    )
}

fn build_type_info_expr(
    hir: &HirModule,
    target_name: &str,
    ast_item: &Item,
    width: PointerWidth,
) -> Option<String> {
    let pw = match width {
        PointerWidth::W32 => 32u32,
        PointerWidth::W64 => 64u32,
    };
    let item_attrs = collect_ast_attr_names(&ast_item.attrs);
    if let Some((&did, s)) = hir.structs.iter().find(|(_, s)| s.name == target_name) {
        let ast_fields = match &ast_item.kind {
            ItemKind::Struct(si) => match &si.body {
                slime_syntax::ast::StructBody::Named(fs) => fs.as_slice(),
                _ => &[],
            },
            _ => &[],
        };
        let layout = crate::comptime_eval::compute_decl_layout(hir, did, width);
        let mut fields_code = String::from("let mut _fs = Vec.new()\n");
        for (idx, f) in s.fields.iter().enumerate() {
            let fty = slime_check::resolve_hir_type(hir, &f.ty);
            let attrs = ast_fields
                .get(idx)
                .map(|af| collect_ast_attr_names(&af.attrs))
                .unwrap_or_else(|| collect_hir_attrs(&f.attrs));
            let fl = layout.fields.get(idx).cloned().unwrap_or_default();
            let _ = writeln!(
                fields_code,
                "_fs.push({})",
                field_info_expr(hir, &f.name, idx, &fty, f.vis.is_pub(), &attrs, &fl)
            );
        }
        return Some(format!(
            "{{ {fields_code}TypeInfo {{ name: String.from({}), is_struct: true, is_enum: false, is_copy: {}, size: {}usize, align: {}usize, gpu_size: {}usize, gpu_align: {}usize, pointer_width: {pw}u32, attrs: {}, fields: _fs, variants: Vec.new() }} }}",
            slime_str_lit(&s.name),
            s.attrs.is_copy,
            layout.size,
            layout.align,
            layout.gpu_size,
            layout.gpu_align,
            vec_str_expr(&item_attrs),
        ));
    }
    if let Some((_, e)) = hir.enums.iter().find(|(_, e)| e.name == target_name) {
        let ast_variants = match &ast_item.kind {
            ItemKind::Enum(ei) => ei.variants.as_slice(),
            _ => &[],
        };
        let mut vars_code = String::from("let mut _vs = Vec.new()\n");
        for (idx, v) in e.variants.iter().enumerate() {
            let vattrs = ast_variants
                .get(idx)
                .map(|av| collect_ast_attr_names(&av.attrs))
                .unwrap_or_default();
            let (is_unit, is_tuple, is_struct, field_count, vfields_code) = match &v.kind {
                HirVariantKind::Unit => (true, false, false, 0usize, "Vec.new()".to_owned()),
                HirVariantKind::Tuple(ts) => {
                    let mut c = String::from("{ let mut _vfs = Vec.new()\n");
                    for (fi, t) in ts.iter().enumerate() {
                        let fty = slime_check::resolve_hir_type(hir, t);
                        let _ = writeln!(
                            c,
                            "_vfs.push({})",
                            field_info_expr(
                                hir,
                                &fi.to_string(),
                                fi,
                                &fty,
                                true,
                                &[],
                                &crate::comptime_eval::FieldLayoutInfo::default(),
                            )
                        );
                    }
                    c.push_str("_vfs }");
                    (false, true, false, ts.len(), c)
                }
                HirVariantKind::Struct(fs) => {
                    let mut c = String::from("{ let mut _vfs = Vec.new()\n");
                    for (fi, f) in fs.iter().enumerate() {
                        let fty = slime_check::resolve_hir_type(hir, &f.ty);
                        let fattrs = collect_hir_attrs(&f.attrs);
                        let _ = writeln!(
                            c,
                            "_vfs.push({})",
                            field_info_expr(
                                hir,
                                &f.name,
                                fi,
                                &fty,
                                f.vis.is_pub(),
                                &fattrs,
                                &crate::comptime_eval::FieldLayoutInfo::default(),
                            )
                        );
                    }
                    c.push_str("_vfs }");
                    (false, false, true, fs.len(), c)
                }
            };
            let _ = writeln!(
                vars_code,
                "_vs.push(VariantInfo {{ name: String.from({}), index: {idx}u32, field_count: {field_count}usize, is_unit: {is_unit}, is_tuple: {is_tuple}, is_struct: {is_struct}, fields: {vfields_code}, attrs: {} }})",
                slime_str_lit(&v.name),
                vec_str_expr(&vattrs),
            );
        }
        return Some(format!(
            "{{ {vars_code}TypeInfo {{ name: String.from({}), is_struct: false, is_enum: true, is_copy: {}, size: 0usize, align: 0usize, gpu_size: 0usize, gpu_align: 0usize, pointer_width: {pw}u32, attrs: {}, fields: Vec.new(), variants: _vs }} }}",
            slime_str_lit(&e.name),
            e.attrs.is_copy,
            vec_str_expr(&item_attrs),
        ));
    }
    None
}

fn struct_field<'a>(
    module: &'a slime_mir::Module,
    val: &'a Value,
    name: &str,
) -> Result<&'a Value, String> {
    let Value::Struct { id, fields } = val else {
        return Err("expected struct value".to_owned());
    };
    let sdef = &module.structs[id.index()];
    let pos = sdef
        .fields
        .iter()
        .position(|f| f.name == name)
        .ok_or_else(|| format!("missing field `{name}` on `{}`", sdef.name))?;
    fields
        .get(pos)
        .ok_or_else(|| format!("field index {pos} out of bounds on `{}`", sdef.name))
}

fn decode_bool(val: &Value) -> Result<bool, String> {
    match val {
        Value::Bool(b) => Ok(*b),
        _ => Err("expected bool".to_owned()),
    }
}

fn decode_vec_values(val: &Value) -> Result<Vec<Value>, String> {
    let Value::Table(tbl) = val else {
        return Err("expected Vec table".to_owned());
    };
    let Some(col) = tbl.columns.first() else {
        return Ok(Vec::new());
    };
    match col {
        ColumnData::Generic(xs) => Ok(xs.clone()),
        _ => Ok((0..tbl.len() as usize).map(|i| tbl.read_row(i)).collect()),
    }
}

fn decode_vec_strings(val: &Value) -> Result<Vec<String>, String> {
    decode_vec_values(val)?
        .into_iter()
        .map(|v| decode_vm_string(&v))
        .collect()
}

struct DecodedItem {
    kind: String,
    target: String,
    name: String,
    ret_ty: String,
    is_pub: bool,
    origin_field: Option<String>,
    attrs: Vec<String>,
    params: Vec<(String, String, String)>,
    fields: Vec<(String, String, bool, Vec<String>)>,
    variants: Vec<(String, String, Vec<String>)>,
    body: Vec<String>,
}

fn field_str(module: &slime_mir::Module, val: &Value, name: &str) -> Result<String, String> {
    decode_vm_string(struct_field(module, val, name)?)
}

fn field_strs(module: &slime_mir::Module, val: &Value, name: &str) -> Result<Vec<String>, String> {
    decode_vec_strings(struct_field(module, val, name)?)
}

#[inline(never)]
fn decode_items(module: &slime_mir::Module, val: &Value) -> Result<Vec<DecodedItem>, String> {
    let raw_items = decode_vec_values(struct_field(module, val, "items")?)?;
    let mut out = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let kind = field_str(module, &item, "kind")?;
        let target = field_str(module, &item, "target")?;
        let name = field_str(module, &item, "name")?;
        let ret_ty = field_str(module, &item, "ret_ty")?;
        let is_pub = decode_bool(struct_field(module, &item, "is_pub")?)?;
        let origin_raw = field_str(module, &item, "origin_field")?;
        let origin_field = (!origin_raw.is_empty()).then_some(origin_raw);
        let attrs = field_strs(module, &item, "attrs")?;
        let body = field_strs(module, &item, "body")?;
        let mut params = Vec::new();
        for p in decode_vec_values(struct_field(module, &item, "params")?)? {
            params.push((
                field_str(module, &p, "mode")?,
                field_str(module, &p, "name")?,
                field_str(module, &p, "ty")?,
            ));
        }
        let mut fields = Vec::new();
        for f in decode_vec_values(struct_field(module, &item, "fields")?)? {
            fields.push((
                field_str(module, &f, "name")?,
                field_str(module, &f, "ty")?,
                decode_bool(struct_field(module, &f, "is_pub")?)?,
                field_strs(module, &f, "attrs")?,
            ));
        }
        let mut variants = Vec::new();
        for v in decode_vec_values(struct_field(module, &item, "variants")?)? {
            variants.push((
                field_str(module, &v, "name")?,
                field_str(module, &v, "payload")?,
                field_strs(module, &v, "attrs")?,
            ));
        }
        out.push(DecodedItem {
            kind,
            target,
            name,
            ret_ty,
            is_pub,
            origin_field,
            attrs,
            params,
            fields,
            variants,
            body,
        });
    }
    Ok(out)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_dot_ident(haystack: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let hb = haystack.as_bytes();
    let needle = format!(".{name}");
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(&needle) {
        let end = start + rel + needle.len();
        if end == hb.len() || !is_ident_byte(hb[end]) {
            return true;
        }
        start += rel + 1;
    }
    false
}

#[inline(never)]
fn apply_hygiene(text: &str, tag: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // Track string interpolation braces so literals stay verbatim while `{expr}` rewrites.
    let mut interp_braces: Vec<usize> = Vec::new();
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                let ch_len = text[i + 1..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[i..i + 1 + ch_len]);
                i += 1 + ch_len;
            } else if b == b'"' {
                out.push('"');
                i += 1;
                in_string = false;
            } else if b == b'{' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                out.push_str("{{");
                i += 2;
            } else if b == b'}' && i + 1 < bytes.len() && bytes[i + 1] == b'}' {
                out.push_str("}}");
                i += 2;
            } else if b == b'{' {
                out.push('{');
                i += 1;
                interp_braces.push(1);
                in_string = false;
            } else {
                let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[i..i + ch_len]);
                i += ch_len;
            }
            continue;
        }
        if let Some(depth) = interp_braces.last_mut() {
            if b == b'{' {
                *depth += 1;
            } else if b == b'}' {
                *depth -= 1;
                if *depth == 0 {
                    interp_braces.pop();
                    out.push('}');
                    i += 1;
                    in_string = true;
                    continue;
                }
            }
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let end = text[i..].find('\n').map_or(bytes.len(), |n| i + n + 1);
            out.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if b == b'r' && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + 1);
                let start = i;
                i = j + 1;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        let mut k = 0;
                        while k < hashes && i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' {
                            k += 1;
                        }
                        if k == hashes {
                            i += 1 + hashes;
                            break;
                        }
                    }
                    i += 1;
                }
                out.push_str(&text[start..i]);
                continue;
            }
        }
        if b == b'"' {
            out.push('"');
            i += 1;
            in_string = true;
            continue;
        }
        if b == b'\'' {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i] == b'\\' {
                i += 1;
            }
            if i < bytes.len() {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
            if i < bytes.len() && bytes[i] == b'\'' {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        if text[i..].starts_with(HYG_PREFIX) && (i == 0 || !is_ident_byte(bytes[i - 1])) {
            let after = &text[i + HYG_PREFIX.len()..];
            if let Some(end) = after.find("__") {
                let ident = &after[..end];
                if !ident.is_empty() && ident.bytes().all(is_ident_byte) {
                    let _ = write!(out, "_h_{tag}_{ident}");
                    i += HYG_PREFIX.len() + end + 2;
                    continue;
                }
            }
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&text[i..i + ch_len]);
        i += ch_len;
    }
    out
}

#[inline(never)]
fn render_item(item: &DecodedItem, tag: &str) -> Result<String, String> {
    let vis = if item.is_pub { "pub " } else { "" };
    let mut out = String::new();
    for a in &item.attrs {
        if a.starts_with('@') {
            let _ = writeln!(out, "{a}");
        } else {
            let _ = writeln!(out, "@{a}");
        }
    }
    let fmt_params = |ps: &[(String, String, String)]| -> String {
        ps.iter()
            .map(|(mode, name, ty)| {
                let name = apply_hygiene(name, tag);
                let mode_p = if mode.is_empty() {
                    String::new()
                } else {
                    format!("{mode} ")
                };
                if ty.is_empty() {
                    format!("{mode_p}{name}")
                } else {
                    format!("{mode_p}{name}: {ty}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let ret_clause = if item.ret_ty.is_empty() {
        String::new()
    } else {
        format!(" -> {}", item.ret_ty)
    };
    match item.kind.as_str() {
        "fn" => {
            let _ = writeln!(out, "{vis}fn {}({}){ret_clause} {{", item.name, fmt_params(&item.params));
            for line in &item.body {
                let _ = writeln!(out, "    {}", apply_hygiene(line, tag));
            }
            out.push('}');
        }
        "impl_method" => {
            let _ = writeln!(out, "impl {} {{", item.target);
            let _ = writeln!(out, "    {vis}fn {}({}){ret_clause} {{", item.name, fmt_params(&item.params));
            for line in &item.body {
                let _ = writeln!(out, "        {}", apply_hygiene(line, tag));
            }
            out.push_str("    }\n}");
        }
        "const" => {
            let expr = item
                .body
                .first()
                .map(|s| apply_hygiene(s, tag))
                .ok_or_else(|| format!("const item `{}` missing initializer", item.name))?;
            let _ = write!(out, "{vis}const {}: {} = {expr}", item.name, item.ret_ty);
        }
        "struct" => {
            let _ = writeln!(out, "{vis}struct {} {{", item.name);
            for (fname, fty, fpub, fattrs) in &item.fields {
                for a in fattrs {
                    let _ = writeln!(out, "    @{a}");
                }
                let fv = if *fpub { "pub " } else { "" };
                let _ = writeln!(out, "    {fv}{fname}: {fty},");
            }
            out.push('}');
        }
        "enum" => {
            let _ = writeln!(out, "{vis}enum {} {{", item.name);
            for (vname, payload, vattrs) in &item.variants {
                for a in vattrs {
                    let _ = writeln!(out, "    @{a}");
                }
                if payload.is_empty() {
                    let _ = writeln!(out, "    {vname},");
                } else {
                    let _ = writeln!(out, "    {vname}{payload},");
                }
            }
            out.push('}');
        }
        other => return Err(format!("unknown generated item kind `{other}`")),
    }
    Ok(out)
}

#[inline(never)]
fn collect_existing_symbols(module: &slime_syntax::ast::Module) -> (Vec<String>, Vec<(String, String)>) {
    let mut tops = Vec::new();
    let mut methods = Vec::new();
    for item in &module.items {
        if matches!(item.kind, ItemKind::Fn(_)) && has_attr(&item.attrs, "derive_fn") {
            continue;
        }
        match &item.kind {
            ItemKind::Fn(f) => { tops.push(f.name.name.clone()); }
            ItemKind::Struct(s) => { tops.push(s.name.name.clone()); }
            ItemKind::Enum(e) => { tops.push(e.name.name.clone()); }
            ItemKind::Const(c) => { tops.push(c.name.name.clone()); }
            ItemKind::Impl(imp) => {
                if let slime_syntax::ast::TypeKind::Path(p) = &imp.target.kind {
                    if let Some(last) = p.segments.last() {
                        for m in &imp.items {
                            if let ItemKind::Fn(f) = &m.kind {
                                methods.push((last.ident.name.clone(), f.name.name.clone()));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (tops, methods)
}

#[inline(never)]
fn collect_target_field_spans(module: &slime_syntax::ast::Module) -> Vec<(String, Vec<(String, Span)>)> {
    let mut map = Vec::new();
    for item in &module.items {
        match &item.kind {
            ItemKind::Struct(s) => {
                let fields = match &s.body {
                    slime_syntax::ast::StructBody::Named(fs) => fs
                        .iter()
                        .map(|f| (f.name.name.clone(), f.span))
                        .collect(),
                    _ => Vec::new(),
                };
                map.push((s.name.name.clone(), fields));
            }
            ItemKind::Enum(e) => {
                let fields = e
                    .variants
                    .iter()
                    .map(|v| (v.name.name.clone(), v.span))
                    .collect();
                map.push((e.name.name.clone(), fields));
            }
            _ => {}
        }
    }
    map
}

type PendingDerive = (String, String, Span, Span, u32, Vec<String>);

#[inline(never)]
fn sort_pending(pending: &mut [PendingDerive]) {
    let mut i = 1;
    while i < pending.len() {
        let mut j = i;
        while j > 0
            && (pending[j - 1].0.as_str(), pending[j - 1].1.as_str())
                > (pending[j].0.as_str(), pending[j].1.as_str())
        {
            pending.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
}

/// Expands all `@derive_fn` custom `@derive(...)` annotations in `source` into standalone,
/// formatted Slime source with full origin maps, hygiene, recursion/budget guards, and
/// SHA-256 content-addressed caching.
#[inline(never)]
pub fn expand_source(
    source: &str,
    width: PointerWidth,
    edition: Edition,
    embed_root: Option<&std::path::Path>,
    declared_resources: Option<&BTreeSet<String>>,
    limits: ComptimeLimits,
) -> Result<ExpandedSource, Vec<Diagnostic>> {
    if !source_may_use_custom_derives(source) {
        return Ok(ExpandedSource {
            source: source.to_owned(),
            expanded: false,
            origins: Vec::new(),
            stats: ComptimeStats::default(),
            target_fields: Vec::new(),
        });
    }
    let parsed = parse_with_edition(FileId(0), source, edition);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.into_vec());
    }
    let mut derive_fns: Vec<(String, Span)> = Vec::new();
    for item in &parsed.module.items {
        if let ItemKind::Fn(f) = &item.kind {
            if has_attr(&item.attrs, "derive_fn") {
                if f.needs.is_some() {
                    return Err(vec![comptime_error(
                        format!("`@derive_fn` `{}` cannot declare effects (`uses {{ ... }}`)", f.name.name),
                        item.span,
                        vec!["no ambient filesystem, clock, or network access allowed in derives".to_owned()],
                    )]);
                }
                if f.params.len() != 1 {
                    return Err(vec![comptime_error(
                        format!("`@derive_fn` `{}` must accept exactly 1 parameter (`info: TypeInfo`)", f.name.name),
                        item.span,
                        vec![],
                    )]);
                }
                derive_fns.push((f.name.name.clone(), item.span));
            }
        }
    }
    let initial_targets: Vec<(String, String, Span, Span)> = parsed
        .module
        .items
        .iter()
        .flat_map(|item| {
            let tname = match &item.kind {
                ItemKind::Struct(s) => s.name.name.as_str(),
                ItemKind::Enum(e) => e.name.name.as_str(),
                _ => return Vec::new(),
            };
            custom_derive_args(&item.attrs)
                .into_iter()
                .map(|(d, aspan)| (tname.to_owned(), d, item.span, aspan))
                .collect::<Vec<_>>()
        })
        .collect();
    if derive_fns.is_empty() && initial_targets.is_empty() {
        return Ok(ExpandedSource {
            source: source.to_owned(),
            expanded: false,
            origins: Vec::new(),
            stats: ComptimeStats::default(),
            target_fields: Vec::new(),
        });
    }

    let target_fields = collect_target_field_spans(&parsed.module);
    let source_idents = collect_ident_refs(source);
    let (mut top_symbols, mut method_symbols) = collect_existing_symbols(&parsed.module);
    let eval_base = build_derive_eval_base(source, &parsed.module);
    let raw_output_src = extract_source_no_custom_derives(source, &parsed.module);
    let mut output_src = format_source_with_edition(&raw_output_src, edition).unwrap_or(raw_output_src);
    if !output_src.is_empty() && !output_src.ends_with('\n') {
        output_src.push('\n');
    }
    // Keep only the current module text for recursive type lookups.
    let mut current_types_src = output_src.clone();
    let mut generated_types_src = String::new();

    let mut origins = Vec::new();
    let mut stats = ComptimeStats::default();
    let mut visited_pairs: Vec<(String, String)> = Vec::new();
    let mut pending: Vec<(String, String, Span, Span, u32, Vec<String>)> = initial_targets
        .into_iter()
        .map(|(t, d, ds, aspan)| (t, d, ds, aspan, 0, Vec::new()))
        .collect();
    // Canonical order ensures reordering unrelated sources leaves byte output identical.
    sort_pending(&mut pending);

    while let Some((target_name, derive_name, decl_span, attr_span, depth, mut trace_chain)) = pending.first().cloned() {
        pending.remove(0);
        if !derive_fns.iter().any(|(k, _)| k == &derive_name) {
            return Err(vec![comptime_error(
                format!("unknown derive `{derive_name}` on `{target_name}`"),
                attr_span,
                vec![format!("define `@derive_fn fn {derive_name}(info: TypeInfo) -> Items`")],
            )]);
        }
        let step_label = format!("derive({derive_name}) on {target_name}");
        let pair = (target_name.clone(), derive_name.clone());
        if visited_pairs.contains(&pair) {
            let mut trace = trace_chain.clone();
            trace.push(step_label);
            return Err(vec![comptime_error(
                format!("recursive derive expansion cycle detected for `{derive_name}` on `{target_name}`"),
                decl_span,
                trace,
            )]);
        }
        visited_pairs.push(pair);
        if depth as usize >= limits.max_depth {
            let mut trace = trace_chain.clone();
            trace.push(step_label);
            return Err(vec![comptime_error(
                format!("derive expansion exceeded max depth ({})", limits.max_depth),
                decl_span,
                trace,
            )]);
        }
        trace_chain.push(step_label);
        stats.max_depth = stats.max_depth.max(depth);

        // Parse current type source so recursively generated structs/enums are inspectable.
        let type_ast = parse_with_edition(FileId(0), &current_types_src, edition);
        if type_ast.diagnostics.has_errors() {
            return Err(type_ast.diagnostics.into_vec());
        }
        let Some(ast_item) = type_ast.module.items.iter().find(|it| match &it.kind {
            ItemKind::Struct(s) => s.name.name == target_name,
            ItemKind::Enum(e) => e.name.name == target_name,
            _ => false,
        }) else {
            return Err(vec![comptime_error(
                format!("derive target type `{target_name}` not found"),
                decl_span,
                trace_chain,
            )]);
        };

        #[inline(never)]
        fn parse_lower(
            src: &str,
            width: PointerWidth,
            edition: Edition,
        ) -> Result<HirModule, Vec<Diagnostic>> {
            let p = parse_with_edition(FileId(0), src, edition);
            if p.diagnostics.has_errors() {
                return Err(p.diagnostics.into_vec());
            }
            let h = slime_hir::lower_module_for_target(slime_hir::ModuleId(0), &p.module, width);
            if h.diagnostics.has_errors() {
                return Err(h.diagnostics.into_vec());
            }
            Ok(h)
        }
        // Compile the derive evaluation unit (`prelude` + types + `@derive_fn` + entry).
        let base_hir = parse_lower(&eval_base, width, edition)?;
        let type_info_expr = match build_type_info_expr(&base_hir, &target_name, ast_item, width) {
            Some(expr) => expr,
            None => {
                // Re-run HIR with any newly derived type definitions merged in.
                let merged_src = format!("{eval_base}\n{generated_types_src}");
                let mhir = parse_lower(&merged_src, width, edition)?;
                match build_type_info_expr(&mhir, &target_name, ast_item, width) {
                    Some(expr) => expr,
                    None => {
                        return Err(vec![comptime_error(
                            format!("cannot build `TypeInfo` for `{target_name}`"),
                            decl_span,
                            trace_chain,
                        )]);
                    }
                }
            }
        };
        let entry_name = "__slime_derive_entry";
        let full_eval_src = format!(
            "{eval_base}\npub fn {entry_name}() -> Items {{\n    let _info = {type_info_expr}\n    {derive_name}(_info)\n}}\n"
        );
        let eval_hir = parse_lower(&full_eval_src, width, edition)?;
        let resource_hashes =
            crate::comptime_eval::collect_declared_resource_hashes_from_source(
                &full_eval_src,
                embed_root,
                declared_resources,
            )?;
        let eval_check = slime_check::check_module_tracking_calls(
            &eval_hir,
            width,
            edition,
            embed_root.map(std::path::Path::to_path_buf),
            false,
            None,
        );
        if eval_check.diagnostics.has_errors() {
            return Err(crate::comptime_eval::wrap_effect_diags(
                eval_check.diagnostics.into_vec(),
            ));
        }
        let eval_mir = crate::lower_to_mir_with_embed_root(
            "derive_eval",
            &eval_hir,
            &eval_check,
            crate::BuildProfile::Dev,
            embed_root.map(std::path::Path::to_path_buf),
        )?;
        let (val, meta) = eval_pure_mir(
            &eval_mir,
            entry_name,
            width,
            &resource_hashes,
            limits,
            decl_span,
            &trace_chain,
        )
        .map_err(|d| vec![*d])?;
        stats.evaluations = stats.evaluations.saturating_add(1);
        if meta.cache_hit {
            stats.cache_hits = stats.cache_hits.saturating_add(1);
        }
        stats.total_steps = stats.total_steps.saturating_add(meta.steps);
        stats.peak_memory_bytes = stats.peak_memory_bytes.max(meta.memory_bytes);

        let items = decode_items(&eval_mir, &val).map_err(|e| {
            vec![comptime_error(
                format!("derive `{derive_name}` returned invalid `Items`: {e}"),
                decl_span,
                trace_chain.clone(),
            )]
        })?;

        let mut new_round_pending = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            // Collision / hygiene check against user-declared symbols.
            match item.kind.as_str() {
                "fn" | "struct" | "enum" | "const" => {
                    if top_symbols.contains(&item.name) {
                        return Err(vec![comptime_error(
                            format!(
                                "derive `{derive_name}` on `{target_name}` generated duplicate item `{}`",
                                item.name
                            ),
                            attr_span,
                            trace_chain.clone(),
                        )]);
                    }
                    top_symbols.push(item.name.clone());
                }
                "impl_method" => {
                    let mp = (item.target.clone(), item.name.clone());
                    if method_symbols.contains(&mp) {
                        return Err(vec![comptime_error(
                            format!(
                                "derive `{derive_name}` on `{target_name}` generated duplicate method `{}.{}`",
                                item.target, item.name
                            ),
                            attr_span,
                            trace_chain.clone(),
                        )]);
                    }
                    method_symbols.push(mp);
                }
                _ => {}
            }

            let mut tag = sha256_hex(
                format!("{derive_name}:{target_name}:{depth}:{idx}").as_bytes(),
            )[..8]
                .to_owned();
            // Guarantee generated hygienic prefix cannot collide with any identifier in user source.
            while source_idents.iter().any(|id| id.starts_with(&format!("_h_{tag}_"))) {
                tag = sha256_hex(format!("{tag}!").as_bytes())[..8].to_owned();
            }
            let rendered_raw = render_item(item, &tag).map_err(|e| {
                vec![comptime_error(
                    format!("derive `{derive_name}` failed to render item: {e}"),
                    decl_span,
                    trace_chain.clone(),
                )]
            })?;
            let formatted = format_source_with_edition(&rendered_raw, edition).map_err(|diags| {
                vec![comptime_error(
                    format!(
                        "derive `{derive_name}` on `{target_name}` emitted invalid syntax for `{}`",
                        item.name
                    ),
                    attr_span,
                    vec![
                        format!("generated:\n{rendered_raw}"),
                        format!("parse error: {}", diags.first().map(|d| d.message.as_str()).unwrap_or("unknown")),
                    ],
                )]
            })?;
            let bytes = formatted.len() as u64;
            stats.total_output_bytes = stats.total_output_bytes.saturating_add(bytes);
            stats.expanded_items = stats.expanded_items.saturating_add(1);
            if stats.total_output_bytes as usize > limits.max_output_bytes {
                return Err(vec![comptime_error(
                    format!(
                        "derive expansion exceeded output size limit ({} B > {} B)",
                        stats.total_output_bytes, limits.max_output_bytes
                    ),
                    attr_span,
                    trace_chain.clone(),
                )]);
            }

            // Detect recursive `@derive(...)` emitted on a generated struct/enum.
            if matches!(item.kind.as_str(), "struct" | "enum") {
                let ip = parse_with_edition(FileId(0), &formatted, edition);
                for gen_item in &ip.module.items {
                    for (sub_d, _) in custom_derive_args(&gen_item.attrs) {
                        new_round_pending.push((
                            item.name.clone(),
                            sub_d,
                            decl_span,
                            attr_span,
                            depth + 1,
                            trace_chain.clone(),
                        ));
                    }
                }
            }

            // Append origin comment + formatted standalone item (strip nested custom derive attrs).
            let clean_item = strip_custom_derives_from_source(&formatted, edition);
            let _ = write!(output_src, "\n// @expanded from derive({derive_name}) on {target_name}\n");
            let start = output_src.len() as u32;
            output_src.push_str(&clean_item);
            if !output_src.ends_with('\n') {
                output_src.push('\n');
            }
            let end = output_src.len() as u32;
            current_types_src.push('\n');
            current_types_src.push_str(&clean_item);
            if matches!(item.kind.as_str(), "struct" | "enum") {
                generated_types_src.push('\n');
                generated_types_src.push_str(&clean_item);
            }

            let field_span = item.origin_field.as_ref().and_then(|fname| {
                target_fields
                    .iter()
                    .find(|(t, _)| t == &target_name)?
                    .1
                    .iter()
                    .find(|(n, _)| n == fname)
                    .map(|(_, s)| *s)
            });
            origins.push(ExpandedOrigin {
                derive_name: derive_name.clone(),
                target_type: target_name.clone(),
                generated_item: item.name.clone(),
                decl_span,
                attr_span,
                field_name: item.origin_field.clone(),
                field_span,
                expanded_start: start,
                expanded_end: end,
                depth,
                steps: meta.steps,
                memory_bytes: meta.memory_bytes,
                output_bytes: bytes,
                cache_key: meta.cache_key.clone(),
                cache_hit: meta.cache_hit,
            });
        }

        if !new_round_pending.is_empty() {
            sort_pending(&mut new_round_pending);
            pending.extend(new_round_pending);
        }
    }

    Ok(ExpandedSource {
        source: output_src,
        expanded: true,
        origins,
        stats,
        target_fields,
    })
}

/// Remaps diagnostics originating inside generated items back to the `@derive(...)`
/// attribute, target declaration, or offending field declaration.
#[inline(never)]
pub fn remap_expanded_diagnostics(
    expanded: &ExpandedSource,
    diags: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    if !expanded.expanded || expanded.origins.is_empty() {
        return diags;
    }
    diags
        .into_iter()
        .map(|d| {
            let hit = d.labels.iter().find_map(|l| {
                expanded.origins.iter().find(|o| {
                    l.span.start >= o.expanded_start && l.span.start < o.expanded_end
                })
            });
            let Some(origin) = hit else {
                return d;
            };
            // Prefer explicit `origin_field`, or match any target field name named in the error.
            let blamed_field_span = origin.field_span.or_else(|| {
                expanded
                    .target_fields
                    .iter()
                    .find(|(t, _)| t == &origin.target_type)
                    .and_then(|(_, fs)| {
                        fs.iter()
                            .find(|(fname, _)| {
                                d.message.contains(&format!("`{fname}`"))
                                    || contains_dot_ident(&d.message, fname)
                            })
                            .map(|(_, s)| *s)
                    })
            });
            let blame = blamed_field_span.unwrap_or(origin.attr_span);
            let mut remapped = Diagnostic::error(d.message.clone());
            remapped.code = d.code;
            remapped = remapped
                .with_primary(
                    blame,
                    format!(
                        "triggered by `@derive({})` on `{}`",
                        origin.derive_name, origin.target_type
                    ),
                )
                .with_secondary(
                    origin.decl_span,
                    format!("declaration of `{}`", origin.target_type),
                )
                .with_note(format!(
                    "origin: derive({}) on {} -> item `{}` (depth {}, {} B)",
                    origin.derive_name,
                    origin.target_type,
                    origin.generated_item,
                    origin.depth,
                    origin.output_bytes
                ));
            remapped
        })
        .collect()
}
