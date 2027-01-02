//! Blood-to-Slime emitter converting `needs` -> `uses`, `fails` -> `Result`,
//! `@overflow(wrap)` -> `.wrapping_*`, `@derive(std.SoA)` -> typed SoA structs,
//! and pre-scanning reassigned `let` bindings into `let mut`.

mod branches;
mod btree;
mod workers;
mod heap;
mod attempts;
mod display;
mod receiver;
mod borrowed;
mod forwarding;
mod checked;
mod json;
mod buffers;
mod budgets;
mod generator;
mod comprehension;
mod intrinsics;
mod layers;
mod handles;
mod text;
mod scalars;
mod mutations;
mod traits;
mod wide;
mod writeback;
use buffers::View;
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
    failures: BTreeMap<String, String>,
    multi_errors: BTreeMap<String, Vec<String>>,
    packed_sizes: BTreeMap<String, u64>,
    packed_layouts: BTreeMap<String, (u64, u64)>,
    pending_layouts: Vec<(StructDecl, Option<String>)>,
    pending_enum_layouts: Vec<(crate::blood::ast::EnumDecl, Option<String>)>,
    ord_unit_enums: BTreeMap<String, Vec<String>>,
    layers: BTreeMap<String, crate::blood::ast::LayerDecl>,
    layer_caps: BTreeMap<String, Vec<String>>,
    services: BTreeMap<String, crate::blood::ast::ServiceDecl>,
    uses_crypto_provider: bool,
    active_crypto_provider: Option<String>,
    crypto_fns: BTreeSet<String>,
    crypto_layer_fns: BTreeMap<(String, String), String>,
    pull_sources: BTreeMap<String, String>,
    /// True when the active function carries `@overflow(wrap)`.
    wrapping_ops: bool,
    uses_workers: bool,
    needs_pool: BTreeSet<String>,
    scheduler_grant: (bool, bool),
    pool_in_scope: bool,
    /// True when the active function had a Blood `fails { ... }` clause.
    in_fails_fn: bool,
    in_attempt: bool,
    current_failure: Option<String>,
    reused_matches: BTreeSet<String>,
    static_texts: Vec<String>,
    static_text_ids: BTreeMap<String, u32>,
    const_strs: BTreeMap<String, String>,
    current_impl_target: Option<String>,
    json_params: BTreeSet<String>,
    visitors: attempts::Visitors,
    error_union: Option<(String, Vec<String>)>,
    /// Local bindings known to be mutated (reassigned, compound-assigned, passed `mut`, or mutated via field/index/push/truncate).
    mut_locals: BTreeSet<String>,
    mutable_methods: BTreeSet<String>,
    display_types: BTreeSet<String>,
    forwarding: BTreeMap<String, FnDecl>,
    nested: BTreeSet<String>,
    borrowed_methods: borrowed::Methods,
    writeback: BTreeMap<String,writeback::Writeback>,
    writing_sink:bool,
    projections: BTreeMap<String,receiver::Projection>,
    derived_show: BTreeMap<String,display::Fields>,
    read_params: BTreeSet<String>,
    /// Local variable simplified types (e.g. `u32`, `u64`, `f32`, `Vec<f32>`, `ParticleSoA`).
    local_types: Vec<BTreeMap<String, String>>,
    /// Receiver names, SoA aliases and writable slice loans in lexical scope.
    view_aliases: BTreeMap<String, View>,
    /// Known function return types for inference.
    fn_ret_types: BTreeMap<String, String>,
    /// Known struct field types `(struct_name, field_name) -> type`.
    tuple_payloads: BTreeMap<(String, String), Vec<String>>,
    struct_fields: BTreeMap<(String, String), String>,
    compact_text: bool,
    ord_fields: BTreeMap<String, Vec<(String, String)>>,
    copy_records: BTreeSet<String>,
    view_return_owners: BTreeSet<String>,
    equality: BTreeSet<String>,
    aggregates: BTreeMap<String, crate::blood::ast::EnumDecl>,
    view_eq: BTreeSet<String>,
    eq_structs: BTreeSet<String>,
    enum_tables: BTreeSet<String>,
    defaults: BTreeMap<String, Vec<(String, Expr)>>,
    cloning: BTreeSet<String>,
    expanding: BTreeSet<(String, String)>,
    variants: BTreeMap<String, BTreeSet<String>>,
    /// Parameter types of known functions for literal suffix & `usize` conversion.
    fn_param_types: BTreeMap<String, Vec<String>>,
    /// Parameter mut flags of known functions.
    fn_param_muts: BTreeMap<String, Vec<bool>>,
    /// Active function's declared return type text (for typing tail expressions).
    cur_ret_ty: Option<String>,
    /// Expected type passed to the innermost call (used to avoid redundant `.len().to_u64().to_usize()`).
    in_usize_ctx: bool,
    /// A propagated error in a Blood test is a failed assertion.
    in_test_body: bool,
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
        failures: BTreeMap::new(),
        multi_errors: BTreeMap::new(),
        packed_sizes: BTreeMap::new(),
        packed_layouts: BTreeMap::new(),
        pending_layouts: Vec::new(),
        pending_enum_layouts: Vec::new(),
        ord_unit_enums: BTreeMap::new(),
        layers: BTreeMap::new(),
        layer_caps: BTreeMap::new(),
        services: BTreeMap::new(),
        uses_crypto_provider: false,
        active_crypto_provider: None,
        crypto_fns: BTreeSet::new(),
        crypto_layer_fns: BTreeMap::new(),
        pull_sources: BTreeMap::new(),
        wrapping_ops: false,
        uses_workers: file.uses_workers,
        needs_pool: BTreeSet::new(),
        scheduler_grant: file.scheduler_grant,
        pool_in_scope: false,
        in_fails_fn: false,
        in_attempt: false,
        current_failure: None,
        reused_matches: BTreeSet::new(),
        static_texts: Vec::new(),
        static_text_ids: BTreeMap::new(),
        const_strs: BTreeMap::new(),
        current_impl_target: None,
        json_params: BTreeSet::new(),
        visitors: attempts::Visitors::discover(items()),
        error_union: None,
        mut_locals: BTreeSet::new(),
        display_types: BTreeSet::new(),
        nested: items()
            .filter_map(|item| match item {
                Item::Struct(s) if s.name.contains('.') => Some(s.name.clone()),
                Item::Enum(s) if s.name.contains('.') => Some(s.name.clone()),
                _ => None,
            })
            .collect(),
        projections: receiver::discover(items()),
        borrowed_methods: borrowed::Methods::default(),
        writeback: BTreeMap::new(),
        writing_sink: false,
        forwarding: forwarding::discover(items()),
        derived_show: BTreeMap::new(),
        mutable_methods: items().filter_map(|item| {
            let Item::Fn(f)=item else { return None };
            let (owner,method)=f.name.rsplit_once('.')?;
            let receiver=f.params.first()?;
            let TypeExpr::Path { segments, .. } = receiver.ty.as_ref()? else { return None };
            (receiver.is_mut && segments.join(".") == owner).then(|| method.to_owned())
        }).collect(),
        read_params: BTreeSet::new(),
        local_types: vec![BTreeMap::new()],
        view_aliases: BTreeMap::new(),
        fn_ret_types: BTreeMap::new(),
        tuple_payloads: BTreeMap::new(),
        struct_fields: BTreeMap::new(),
        compact_text: items().any(|item|matches!(item,Item::Fn(f) if has_attr(&f.attrs,"budget")))
            && items().any(|item| match item {
                Item::Struct(s) => s.fields.iter().any(|f| fmt_type_static(&f.ty, &[]) == "str"),
                Item::Enum(e) => e.variants.iter().any(|v| {
                    v.tuple_fields.iter().chain(v.struct_fields.iter().map(|f| &f.ty))
                        .any(|ty| fmt_type_static(ty, &[]) == "str")
                }),
                _ => false,
            })
            || items().any(|item|match item {
            Item::Struct(s) => s.fields.iter().any(|f|fmt_type_static(&f.ty, &[])=="Option<str>"),
            Item::Fn(f) if !f.ret_view => f.ret_ty.as_ref().is_some_and(|t|fmt_type_static(t,&[])=="Option<str>"),
            _=>false,
        }),
        ord_fields:BTreeMap::new(),
        copy_records: items().filter_map(|item| match item {
            Item::Struct(st) if derives_copy(&st.attrs) && !has_attr(&st.attrs, "linear") => {
                Some(safe_ident(&st.name))
            }
            _ => None,
        }).collect(),
        view_return_owners: items().filter_map(|item| match item {
            Item::Impl(decl) if decl.methods.iter().any(|m| m.ret_view) => {
                Some(fmt_type_static(&decl.target, &[]))
            }
            Item::Fn(f) if f.ret_view => {
                f.params.first().and_then(|p| p.ty.as_ref()).map(|t| fmt_type_static(t, &[]))
            }
            _ => None,
        }).collect(),
        equality: BTreeSet::from(["_BloodBitSet".into()]),
        aggregates: BTreeMap::new(),
        view_eq: BTreeSet::new(),
        eq_structs: BTreeSet::new(),
        enum_tables: BTreeSet::new(),
        defaults: BTreeMap::new(),
        cloning: BTreeSet::new(),
        expanding: BTreeSet::new(),
        variants: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        fn_param_muts: BTreeMap::new(),
        cur_ret_ty: None,
        in_usize_ctx: false,
        in_test_body: false,
        in_test_file: is_test_file,
    };

    if ctx.compact_text {
        ctx.declare_utf8_decode();
        ctx.declare("owned_text",include_str!("emit/owned_text.slime"));
        ctx.declare("decimal_digits",include_str!("emit/decimal_digits.slime"));
    }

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
    ctx.resolve_layouts();

    for projection in ctx
        .projections
        .values()
        .filter(|p| !p.method)
        .cloned()
        .collect::<Vec<_>>()
    {
        ctx.index_item(&Item::Fn(projection.helper), None);
    }
    ctx.index_writeback(items());
    // Slime's constant declaration grammar cannot refer to a comptime
    // accessor. Carry the binding mode to dependent constants, in any order.
    loop {
        let count=ctx.enum_tables.len();
        for item in items() {
            if let Item::Const(c)=item {
                if computed_constant(&c.value,&ctx.enum_tables) {
                    ctx.enum_tables.insert(safe_ident(&c.name));
                }
            }
        }
        if count==ctx.enum_tables.len() {break}
    }
    if ctx.compact_text {
        let keys: Vec<String> = ctx.enum_tables.iter().cloned().collect();
        for k in keys {
            if let Some(ty) = ctx.local_types[0].get(&k).cloned() {
                if ty.contains("<str>") {
                    ctx.local_types[0].insert(k, ty.replace("<str>", "<_BloodText>"));
                }
            }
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
    ctx.emit_visitors();
    ctx.emit_crypto_provider_enum();
    if ctx.compact_text {
        let mut body = String::from("fn _blood_static_str(id: u32) -> str {\n");
        if ctx.static_texts.is_empty() {
            body.push_str("    let _ = id\n    \"\"\n}");
        } else {
            body.push_str("    match id {\n");
            for (idx, text) in ctx.static_texts.iter().enumerate() {
                body.push_str(&format!(
                    "        {}u32 => {},\n",
                    idx + 1,
                    escape_slime_string(text)
                ));
            }
            body.push_str("        _ => \"\",\n    }\n}");
        }
        ctx.em.writeln(&body);
    }
    if ctx.em.out.contains("_BloodUnit")
        || ctx.helpers.values().any(|body| body.contains("_BloodUnit"))
    {
        ctx.declare("unit", "@copy\nstruct _BloodUnit {}");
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

fn derives_copy(attrs: &[Attr]) -> bool {
    attrs
        .iter()
        .any(|attr| attr.name == "derive" && attr.args.iter().any(|ty| ty == "Copy"))
}

fn derives_eq(attrs: &[Attr]) -> bool {
    attrs
        .iter()
        .any(|attr| attr.name == "derive" && attr.args.iter().any(|ty| ty == "Eq" || ty == "std.Eq"))
}

fn expr_has_struct_or_call(expr: &Expr) -> bool {
    match expr {
        Expr::StructLit { .. } | Expr::Call { .. } | Expr::Block(..) => true,
        Expr::Paren(inner, _) | Expr::Unary(_, inner, _) => expr_has_struct_or_call(inner),
        Expr::Array(vals, _) | Expr::Tuple(vals, _) => vals.iter().any(expr_has_struct_or_call),
        _ => false,
    }
}

fn computed_constant(expr:&Expr,calls:&BTreeSet<String>)->bool {
    match expr {
        Expr::Ident(name,_)=> calls.contains(&safe_ident(name)),
        Expr::Call{..} | Expr::Block(..) => true,
        Expr::StructLit { fields, base, .. } => {
            fields.iter().any(|(_, e)| computed_constant(e, calls))
                || base.as_ref().is_some_and(|e| computed_constant(e, calls))
        }
        Expr::Field(base,name,_)=>intrinsics::path(base)
            .and_then(|owner|blood_std_const(owner.strip_prefix("std.")?,name))
            .is_some_and(|value|value.contains(".from_bits(")),
        Expr::Paren(inner,_)|Expr::Unary(_,inner,_)=>computed_constant(inner,calls),
        Expr::Binary(_,lhs,rhs,_)=>computed_constant(lhs,calls) || computed_constant(rhs,calls),
        Expr::Array(values,_)|Expr::Tuple(values,_)=>values.iter().any(|expr|computed_constant(expr,calls)),
        _=>false
    }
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

fn type_args(args: &[String]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        format!("<{}>", args.join(", "))
    }
}

fn fmt_type_static(ty: &TypeExpr, namespace: &[String]) -> String {
    fmt_scoped_type(ty, namespace, &BTreeSet::new())
}

fn fmt_scoped_type(ty: &TypeExpr, namespace: &[String], nested: &BTreeSet<String>) -> String {
    match ty {
        TypeExpr::Number(n) => n.clone(),
        TypeExpr::Array(elem, n) => format!("[{}; {n}]", fmt_scoped_type(elem, namespace, nested)),
        TypeExpr::View(inner) => {
            let ty = fmt_scoped_type(inner, namespace, nested);
            if ty == "str" || ty.starts_with('[') {
                ty
            } else {
                format!("view {ty}")
            }
        }
        TypeExpr::Mutable(inner) => format!("mut {}", fmt_scoped_type(inner, namespace, nested)),
        TypeExpr::Callback(params, ret) => {
            let params = params
                .iter()
                .map(|p| fmt_scoped_type(p, namespace, nested))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "fn({params}) -> {}",
                fmt_scoped_type(ret, namespace, nested)
            )
        }
        TypeExpr::Unit => "()".to_owned(),
        TypeExpr::Slice(elem) => format!("[{}]", fmt_scoped_type(elem, namespace, nested)),
        TypeExpr::Tuple(elems) => {
            let parts: Vec<String> = elems
                .iter()
                .map(|t| fmt_scoped_type(t, namespace, nested))
                .collect();
            format!("({})", parts.join(", "))
        }
        TypeExpr::Path { segments, args } => {
            let segments = segments.strip_prefix(namespace).filter(|rest| !rest.is_empty()).unwrap_or(segments);
            if segments.len() >= 2 && segments[1] == "SoA" {
                return format!("{}SoA", safe_ident(&segments[0]));
            }
            let base = if segments.len() > 1 && nested.contains(&segments.join(".")) {
                safe_ident(&segments.join("."))
            } else if segments.first().is_some_and(|s| s == "std") && segments.len() > 1 {
                segments[1..].iter().map(|s| safe_ident(s)).collect::<Vec<_>>().join(".")
            } else {
                segments.iter().map(|s| safe_ident(s)).collect::<Vec<_>>().join(".")
            };
            if base == "verify.Proof" && matches!(args.as_slice(), [TypeExpr::Unit]) {
                return "_BloodProof".into();
            }
            let base = match base.as_str() {
                "crypto.Sha256" => "_BloodSha256".into(),
                "crypto.Error" => "_BloodCryptoError".into(),
                "log.Level" => "_BloodLogLevel".into(),
                "log.Record.Kind" => "_BloodLogRecordKind".into(),
                "log.SpanStatus" => "_BloodSpanStatus".into(),
                "log.TraceId" => "_BloodTraceId".into(),
                "log.SpanId" => "_BloodSpanId".into(),
                "log.SpanContext" => "_BloodSpanContext".into(),
                "log.SpanOpen" => "_BloodSpanOpen".into(),
                "log.Value" => "_BloodLogValue".into(),
                "log.Field" => "_BloodLogField".into(),
                "log.OwnedField" => "_BloodOwnedField".into(),
                "log.Record" => "_BloodLogRecord".into(),
                "sys.IoKind" => "_BloodIoKind".into(),
                "sys.IoError" => "_BloodIoError".into(),
                "sys.FileKind" => "_BloodFileKind".into(),
                "sys.OpenHow" => "_BloodOpenHow".into(),
                "sys.Stat" => "_BloodStat".into(),
                "os.Fd" => "_BloodFd".into(),
                "time.Timestamp" => "_BloodTimestamp".into(),
                "enc.Case" => "_BloodCase".into(),
                "hash.Blake3" => "_BloodBlake3".into(),
                "hash.Xxh64" => "_BloodXxh64".into(),
                "text.Char" => "u32".into(),
                "text.Decoded" => "_BloodDecoded".into(),
                "json.Token" => "_BloodJsonToken".into(),
                "json.Bad" => "_BloodJsonBad".into(),
                "json.Kind" => "_BloodJsonKind".into(),
                "json.Pull" => "_BloodJsonPull".into(),
                "json.Surrogate" => "_BloodJsonSurrogate".into(),
                "json.Writer" => "_BloodJsonWriter".into(),
                "json.Value" => "_BloodJsonValue".into(),
                "u64.Wide" => "_BloodWide".into(),
                "bigint.BigInt" => "BigInt".into(),
                "buf" => "Vec".to_owned(),
                "bytes.SpareWriter" => "_BloodSpareWriter".to_owned(),
                "Tape" if segments.first().is_some_and(|s| s == "std") => "_BloodTape".into(),
                "rand.Rng" => "_BloodRng".to_owned(),
                "BitSet" if segments.first().is_some_and(|s| s == "std") => "_BloodBitSet".into(),
                "Bytes" | "bytes.Bytes" => "Vec<u8>".to_owned(),
                other => other.to_owned(),
            };
            if args.is_empty() {
                base
            } else {
                let a: Vec<String> = args
                    .iter()
                    .map(|t| {
                        if matches!(t, TypeExpr::Unit) && base != "Result" {
                            "_BloodUnit".to_owned()
                        } else {
                            fmt_scoped_type(t, namespace, nested)
                        }
                    })
                    .collect();
                match (base.as_str(), a.as_slice()) {
                    ("Vec" | "Set",[elem]) if elem=="str" => format!("{base}<String>"),
                    ("Map", [key, value]) if key == "str" => format!("Map<String, {value}>"),
                    ("BTreeMap", [key, value]) => {
                        let k = if key == "str" { "String" } else { key.as_str() };
                        format!("_BloodBTreeMap_{}_{}", safe_ident(k), safe_ident(value))
                    }
                    ("BTreeSet", [key]) => {
                        let k = if key == "str" { "String" } else { key.as_str() };
                        format!("_BloodBTreeSet_{}", safe_ident(k))
                    }
                    ("crypto.Secret", [inner]) => inner.clone(),
                    ("simd", [elem, width]) if elem=="bool" && matches!(width.as_str(),"2" | "4" | "8" | "16" | "32" | "64") => format!("_Blood_{elem}x{width}"),
                    ("simd", [elem, width]) if intrinsics::lanes(&format!("_Blood_{elem}x{width}")).is_some() => format!("_Blood_{elem}x{width}"),
                    _ => format!("{base}<{}>", a.join(", ")),
                }
            }
        }
    }
}

impl BloodCtx<'_> {
    fn index_item(&mut self, item: &Item, alias: Option<&str>) {
        self.index_borrowed_method(item);
        match item {
            Item::Const(c) => {
                let id = safe_ident(alias.unwrap_or(&c.name));
                let ty = self.fmt_type(&c.ty);
                if ty == "str" {
                    if let Expr::Str(s, _) = &c.value {
                        self.const_strs.insert(id.clone(), s.clone());
                    }
                }
                self.local_types[0].insert(id.clone(), ty);
                if matches!(&c.value, Expr::StructLit { .. })
                    || matches!(&c.value, Expr::Array(items, _) if items.iter().any(expr_has_struct_or_call))
                    || !c.is_pub
                        && (matches!(&c.value, Expr::Call { .. })
                            || matches!(&c.value, Expr::Array(items, _)
                                if items.iter().any(|item| matches!(item, Expr::DotVariant { .. }))))
                {
                    self.enum_tables.insert(id);
                }
            }
            Item::Enum(en) => {
                let name = safe_ident(alias.unwrap_or(&en.name));
                self.index_enum_layout(en, alias);
                if en.variants.iter().all(|v| v.tuple_fields.is_empty() && v.struct_fields.is_empty())
                    && en.attrs.iter().any(|a| a.name == "derive" && a.args.iter().any(|s| matches!(s.as_str(), "Ord" | "std.Ord")))
                {
                    self.ord_unit_enums.insert(
                        name.clone(),
                        en.variants.iter().map(|v| safe_ident(&v.name)).collect(),
                    );
                }
                if en.variants.iter().any(|v|!v.tuple_fields.is_empty() || !v.struct_fields.is_empty()) {
                    self.aggregates.insert(name.clone(),en.clone());
                }
                self.unit_hash(en);
                if display::derives_show(&en.attrs) {
                    self.derived_show.insert(name.clone(),display::Fields::Enum(en.variants.clone()));
                }
                for variant in &en.variants {
                    let id = safe_ident(&variant.name);
                    self.variants.entry(id.clone()).or_default().insert(name.clone());
                    if !variant.tuple_fields.is_empty() {
                        self.tuple_payloads.insert(
                            (name.clone(), id.clone()),
                            variant
                                .tuple_fields
                                .iter()
                                .map(|t| self.owned_type(t))
                                .collect(),
                        );
                    }
                    let defaults = variant.struct_fields.iter()
                        .filter_map(|field| field.default.as_ref().map(|expr|(field.name.clone(),expr.clone())))
                        .collect::<Vec<_>>();
                    if !defaults.is_empty() {
                        self.defaults.insert(format!("{name}.{id}"), defaults);
                    }
                    for field in &variant.struct_fields {
                        self.struct_fields.insert(
                            (format!("{name}.{id}"), safe_ident(&field.name)),
                            self.owned_type(&field.ty),
                        );
                    }
                }
            }
            Item::Struct(st) => {
                self.index_layout(st,alias);
                if display::derives_show(&st.attrs) {
                    self.derived_show.insert(safe_ident(alias.unwrap_or(&st.name)),display::Fields::Struct(st.fields.clone()));
                }
                let defaults = st.fields.iter().filter_map(|field| {
                    field.default.as_ref().map(|expr| (field.name.clone(), expr.clone()))
                }).collect();
                self.defaults.insert(safe_ident(alias.unwrap_or(&st.name)), defaults);
                let fields: Vec<(String, String)> = st
                    .fields
                    .iter()
                    .map(|f| (safe_ident(&f.name), self.owned_type(&f.ty)))
                    .collect();
                if st.attrs.iter().any(|a|a.name=="derive" && a.args.iter().any(|v| matches!(v.as_str(),"Ord" | "std.Ord"))) {
                    self.ord_fields.insert(safe_ident(alias.unwrap_or(&st.name)),fields.clone());
                }
                for (fname, fty) in &fields {
                    self.struct_fields
                        .insert((safe_ident(alias.unwrap_or(&st.name)), fname.clone()), fty.clone());
                }
                if derives_eq(&st.attrs) {
                    self.eq_structs.insert(safe_ident(alias.unwrap_or(&st.name)));
                }
                if (fields.iter().any(|(_,ty)|ty.starts_with('[') || ty.starts_with("Vec<") || matches!(ty.as_str(), "_BloodText" | "_BloodOptionalText"))
                    || !fields.is_empty() && fields.iter().all(|(_,ty)|is_int_type_name(ty) || ty == "bool"))
                    && st.attrs.iter().any(|a|a.name=="derive" && a.args.iter().any(|v| matches!(v.as_str(),"Eq" | "std.Eq"))) {
                    self.view_eq.insert(safe_ident(alias.unwrap_or(&st.name)));
                }
                if has_soa_derive(&st.attrs) {
                    self.soa_structs.insert(safe_ident(alias.unwrap_or(&st.name)), fields);
                }
            }
            Item::Impl(decl) => {
                if decl.trait_name.as_deref()==Some("std.Show") {
                    self.display_types.insert(self.fmt_type(&decl.target));
                }
                if decl.trait_name.as_deref() == Some("std.Eq") {
                    self.equality.insert(self.fmt_type(&decl.target));
                }
            }
            Item::Layer(layer) => {
                self.index_layer(layer);
                if layer
                    .provides
                    .iter()
                    .any(|p| p == "crypto.Crypto" || p == "Crypto")
                {
                    self.uses_crypto_provider = true;
                }
            }
            Item::Service(svc) => {
                self.index_service(svc);
            }
            Item::Fn(f) => {
                let fname = safe_ident(alias.unwrap_or(&f.name));
                if f.needs.iter().any(|cap| cap == "crypto.Crypto" || cap == "Crypto") {
                    self.crypto_fns.insert(fname.clone());
                    self.uses_crypto_provider = true;
                }
                if f.needs.iter().any(|cap| cap == "std.tasks.Tasks") {
                    self.needs_pool.insert(fname.clone());
                }
                if f.fails.len() > 1 {
                    self.multi_errors.insert(fname.clone(),f.fails.iter().map(|s|leaf_error_type(s)).collect());
                }
                if !f.fails.is_empty() {
                    self.fails_fns.insert(fname.clone());
                    if let [error] = f.fails.as_slice() {
                        self.failures.insert(fname.clone(), leaf_error_type(error));
                    }
                }
                if let Some(rt) = &f.ret_ty {
                    self.fn_ret_types
                        .insert(fname.clone(), self.result_type(rt,f.ret_view));
                }
                let ptypes = f
                    .params
                    .iter()
                    .map(|p| {
                        p.ty.as_ref()
                            .map(|t|if p.is_mut {self.owned_type(t)} else {self.fmt_type(t)})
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
                let unit_only = en
                    .variants
                    .iter()
                    .all(|v| v.tuple_fields.is_empty() && v.struct_fields.is_empty());
                if derives_copy(&en.attrs) || unit_only {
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
                            .map(|t| self.owned_type(t))
                            .collect();
                        self.em.writeln(&format!("{}({}),", safe_ident(&v.name), fs.join(", ")));
                    } else if !v.struct_fields.is_empty() {
                        let fs: Vec<String> = v
                            .struct_fields
                            .iter()
                            .map(|f| format!("{}: {}", safe_ident(&f.name), self.owned_type(&f.ty)))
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
                if let Some(projection) = self.projections.get(&f.name).cloned() {
                    if projection.method {
                        self.emit_fn(&projection.helper, None);
                    } else {
                        // Both forms belong to the same source item. Keep the
                        // full signature for function values and computed places.
                        self.em.enter_fn(safe_ident(&f.name));
                        self.emit_definition(f, None);
                        let comments = std::mem::take(&mut self.em.comments);
                        self.emit_definition(&projection.helper, None);
                        self.em.comments = comments;
                        self.em
                            .exit_fn(f.line, self.in_test_file && f.name.starts_with("test_"));
                    }
                } else {
                    if let Some(expanded) = self.forwarding.remove(&f.name) {
                        // The callee retains its own source comments. Its
                        // inlined body must not consume intervening comments.
                        let comments = std::mem::take(&mut self.em.comments);
                        self.emit_fn(&expanded, None);
                        self.em.comments = comments;
                    } else {
                        self.emit_fn(f, None);
                    }
                }
            }
            Item::Const(c) => {
                self.em.flush_comments_before(c.line);
                let vis = if c.is_pub { "pub " } else { "" };
                let ty_s = if self.enum_tables.contains(&safe_ident(&c.name)) && self.compact_text {
                    self.fmt_type(&c.ty).replace("<str>", "<_BloodText>")
                } else {
                    self.fmt_type(&c.ty)
                };
                let outer_mut = std::mem::take(&mut self.mut_locals);
                if let Expr::Block(statements, _) = &c.value {
                    self.mut_locals = self.collect_mut_locals(statements);
                }
                let val_s = self.render_expr(&c.value, Some(&ty_s));
                self.mut_locals = outer_mut;
                let id = safe_ident(&c.name);
                if self.enum_tables.contains(&id) {
                    // The Slime constant evaluator accepts aggregate arrays but
                    // cannot yet resolve inferred enum tags or String/Text constructors inside them.
                    let can_comptime = computed_constant(&c.value, &self.enum_tables)
                        && !val_s.contains("_BloodText.from_str(")
                        && !val_s.contains("String.from(");
                    let body = if can_comptime {
                        format!("comptime {{ {val_s} }}")
                    } else { val_s };
                    self.em.writeln(&format!("{vis}fn {id}() -> {ty_s} {{ {body} }}"));
                } else {
                    self.em.writeln(&format!("{vis}const {id}: {ty_s} = {val_s}"));
                }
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
                if let Some(attrs) = &t.campaign {
                    self.emit_campaign(t, attrs, &uses_clause);
                } else if let Some(seed) = &t.seed {
                    // Keep cases isolated, including returns from early exits.
                    let name = format!("_blood_seeded_{}", self.em.fn_records.len());
                    let param = safe_ident(seed);
                    self.em.writeln(&format!("for seed in 0u64..8u64 {{ {name}(seed) }}"));
                    self.em.indent -= 1;
                    self.em.writeln("}");
                    self.em.writeln(&format!("fn {name}({param}: u64){uses_clause} {{"));
                    self.em.indent += 1;
                    self.bind_local(&param, "u64".into());
                }
                self.mut_locals = self.collect_mut_locals(&t.body);
                self.view_aliases.clear();
                self.wrapping_ops = false;
                self.in_fails_fn = false;
                self.cur_ret_ty = None;
                self.in_test_body = true;
                self.emit_stmts(&t.body, false);
                self.in_test_body = false;
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
                self.em.exit_fn(t.line, true);
            }
            Item::Trait {
                is_pub,
                name,
                generics,
                methods,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vis = if *is_pub { "pub " } else { "" };
                self.em.writeln(&format!(
                    "{vis}trait {}{} {{",
                    safe_ident(name),
                    type_args(generics)
                ));
                self.em.indent += 1;
                for method in methods {
                    self.emit_fn(method, Some("Self"));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::Impl(imp) => {
                self.em.flush_comments_before(imp.line);
                if self.standard_impl(imp) { return; }
                let arguments: Vec<_> = imp.trait_args.iter().map(|ty| self.fmt_type(ty)).collect();
                let gens = type_args(&imp.generics);
                let owner = self.fmt_type(&imp.target);
                let sink = self
                    .writeback
                    .get(&owner)
                    .and_then(|plan| plan.sink_type(imp.trait_name.as_deref()?))
                    .map(str::to_owned);
                self.writing_sink = sink.is_some();
                let is_json_impl = imp.trait_name.as_deref() == Some("std.Json");
                let target_ty = sink.as_deref().unwrap_or(&owner);
                let header = match &imp.trait_name {
                    Some(tr) if tr == "std.Json" => {
                        self.declare_pull();
                        format!("impl{gens} Json for {target_ty} {{")
                    }
                    Some(tr) => format!(
                        "impl{gens} {tr}{} for {target_ty} {{",
                        type_args(&arguments)
                    ),
                    None => format!("impl{gens} {owner} {{"),
                };
                self.current_impl_target = Some(owner.clone());
                self.em.writeln(&header);
                self.em.indent += 1;
                if is_json_impl {
                    let size = self.packed_sizes.get(&owner).copied().unwrap_or(24);
                    self.em.writeln(&format!("fn json_size(self) -> u64 {{ {size}u64 }}"));
                }
                let mut extras = Vec::new();
                for m in &imp.methods {
                    if is_json_impl && !matches!(m.name.as_str(), "to_json" | "from_json") {
                        extras.push(m);
                    } else {
                        self.emit_fn(m, Some(&owner));
                    }
                }
                self.writing_sink = false;
                self.em.indent -= 1;
                self.em.writeln("}");
                if !extras.is_empty() {
                    self.em.writeln(&format!("impl{gens} {owner} {{"));
                    self.em.indent += 1;
                    for m in extras {
                        self.emit_fn(m, Some(&owner));
                    }
                    self.em.indent -= 1;
                    self.em.writeln("}");
                }
                self.current_impl_target = None;
                self.em.writeln("");
            }
            Item::Layer(layer) => self.emit_layer_item(layer),
            Item::Service(svc) => self.emit_service_item(svc),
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
        self.derive_json(st);
        let view = !self.writeback.get(&name).is_some_and(|p|p.detached()) && st.fields.iter().any(|f| matches!(f.ty, TypeExpr::Slice(_)));
        let table = self.enum_tables.iter().any(|id| self.local_types[0].get(id) == Some(&name))
            && st.fields.iter().all(|f| matches!(f.ty, TypeExpr::Array(..)));
        let owns_text = st.fields.iter().any(|field| self.fmt_type(&field.ty) == "str");
        let is_linear = has_attr(&st.attrs, "linear");
        let all_copy = !is_linear
            && !self.copy_records.contains(&name)
            && !self.view_return_owners.contains(&name)
            && !st.fields.is_empty()
            && !view
            && !owns_text
            && st.fields.iter().all(|f| {
                let ft = self.owned_type(&f.ty);
                is_int_type_name(&ft)
                    || is_float_type_name(&ft)
                    || matches!(ft.as_str(), "bool" | "char")
                    || self.copy_records.contains(&ft)
                    || self.ord_unit_enums.contains_key(&ft)
                    || self.variants.values().any(|s| s.contains(&ft)) && !self.aggregates.contains_key(&ft)
            });
        if all_copy {
            self.copy_records.insert(name.clone());
        }
        if !is_linear && !owns_text && (derives_copy(&st.attrs) || table || all_copy) {
            self.em.writeln("@copy");
        }
        let vis = if st.is_pub { "pub " } else { "" };
        let gens = if st.generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", st.generics.join(", "))
        };
        let qualifier = if view { "view " } else { "" };
        self.em.writeln(&format!("{vis}{qualifier}struct {name}{gens} {{"));
        self.em.indent += 1;
        for f in &st.fields {
            if self.writeback.get(&name).is_some_and(|p| p.omits(&f.name)) {
                continue;
            }
            let fvis = if f.is_pub { "pub " } else { "" };
            self.em
                .writeln(&format!("{fvis}{}: {},", safe_ident(&f.name), self.owned_type(&f.ty)));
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
            // Assertions are checked directly by Slime, with no host provider.
            if cap == "std.test.Asserts" {
                continue;
            }
            if cap == "std.tasks.Tasks" {
                self.task_scope();
                if !mapped.iter().any(|m| m == "Tasks") {
                    mapped.push("Tasks".to_owned());
                }
                continue;
            }
            let m = map_blood_capability(cap);
            self.em.capabilities.insert(m.clone());
            if !mapped.contains(&m) {
                mapped.push(m);
            }
        }
        if mapped.is_empty() { return String::new(); }
        format!(" uses {{ {} }}", mapped.join(", "))
    }

    fn eq_field_expr(&mut self, ty: &str, a: &str, b: &str) -> String {
        if let Some(elem) = ty
            .strip_prefix("Vec<")
            .and_then(|s| s.strip_suffix('>'))
            .filter(|elem| {
                matches!(*elem, "_BloodText" | "_BloodOptionalText")
                    || self.equality.contains(*elem)
                    || self.view_eq.contains(*elem)
                    || self.eq_structs.contains(*elem)
                    || self.aggregates.get(*elem).is_some_and(|e| derives_eq(&e.attrs))
            })
        {
            let elem_cmp = if elem == "_BloodText" {
                "a[i].as_str() == b[i].as_str()".to_owned()
            } else if elem == "_BloodOptionalText" {
                "a[i].view() == b[i].view()".to_owned()
            } else if self.equality.contains(elem) {
                "a[i].eq(b[i])".to_owned()
            } else if self.view_eq.contains(elem) || self.eq_structs.contains(elem) {
                let h = self.declare_struct_eq(elem);
                format!("{h}(a[i], b[i])")
            } else {
                let h = self.declare_enum_eq(elem);
                format!("{h}(a[i], b[i])")
            };
            let id = format!("_blood_eq_rows_{}", safe_ident(elem));
            self.declare(
                &id,
                &format!(
                    "fn {id}(a: Vec<{elem}>, b: Vec<{elem}>) -> bool {{
    if a.len() != b.len() {{ return false }}
    for i in 0usize..a.len() {{ if !({elem_cmp}) {{ return false }} }}
    true
}}"
                ),
            );
            format!("{id}({a}, {b})")
        } else if self.equality.contains(ty) {
            format!("{a}.eq({b})")
        } else if self.view_eq.contains(ty) || self.eq_structs.contains(ty) {
            let helper = self.declare_struct_eq(ty);
            format!("{helper}({a}, {b})")
        } else if self.aggregates.get(ty).is_some_and(|e| derives_eq(&e.attrs)) {
            let helper = self.declare_enum_eq(ty);
            format!("{helper}({a}, {b})")
        } else if ty == "_BloodText" {
            format!("{a}.as_str() == {b}.as_str()")
        } else if ty == "_BloodOptionalText" {
            format!("{a}.view() == {b}.view()")
        } else if ty.starts_with('[') && !ty.contains(';') {
            self.declare_slice_eq();
            format!("_blood_eq_slice({a}, {b})")
        } else {
            format!("{a} == {b}")
        }
    }

    fn declare_struct_eq(&mut self, name: &str) -> String {
        let helper = format!("_blood_eq_{}", safe_ident(name));
        if self.helpers.contains_key(&helper) {
            return helper;
        }
        self.helpers.insert(helper.clone(), String::new());
        let fields: Vec<(String, String)> = self
            .struct_fields
            .iter()
            .filter(|((owner, _), _)| owner == name)
            .map(|((_, field), ty)| (field.clone(), ty.clone()))
            .collect();
        let comparisons: Vec<String> = fields
            .iter()
            .map(|(field, ty)| self.eq_field_expr(ty, &format!("a.{field}"), &format!("b.{field}")))
            .collect();
        let cond = if comparisons.is_empty() {
            "true".to_owned()
        } else {
            comparisons.join(" && ")
        };
        self.helpers.insert(
            helper.clone(),
            format!("fn {helper}(a: {name}, b: {name}) -> bool {{ {cond} }}"),
        );
        helper
    }

    fn declare_enum_eq(&mut self, name: &str) -> String {
        let helper = format!("_blood_eq_{}", safe_ident(name));
        if self.helpers.contains_key(&helper) {
            return helper;
        }
        self.helpers.insert(helper.clone(), String::new());
        let Some(en) = self.aggregates.get(name).cloned() else {
            return helper;
        };
        let mut arms = Vec::new();
        for v in &en.variants {
            let tag = safe_ident(&v.name);
            if !v.struct_fields.is_empty() {
                let lhs_binds: Vec<String> = v
                    .struct_fields
                    .iter()
                    .map(|f| {
                        let id = safe_ident(&f.name);
                        format!("{id}: _a_{id}")
                    })
                    .collect();
                let rhs_binds: Vec<String> = v
                    .struct_fields
                    .iter()
                    .map(|f| {
                        let id = safe_ident(&f.name);
                        format!("{id}: _b_{id}")
                    })
                    .collect();
                let checks: Vec<String> = v
                    .struct_fields
                    .iter()
                    .map(|f| {
                        let id = safe_ident(&f.name);
                        let ty = self.owned_type(&f.ty);
                        self.eq_field_expr(&ty, &format!("_a_{id}"), &format!("_b_{id}"))
                    })
                    .collect();
                arms.push(format!(
                    ".{tag} {{ {} }} => match b {{ .{tag} {{ {} }} => {}, _ => false }}",
                    lhs_binds.join(", "),
                    rhs_binds.join(", "),
                    checks.join(" && ")
                ));
            } else if !v.tuple_fields.is_empty() {
                let lhs_binds: Vec<String> = (0..v.tuple_fields.len()).map(|i| format!("_a_{i}")).collect();
                let rhs_binds: Vec<String> = (0..v.tuple_fields.len()).map(|i| format!("_b_{i}")).collect();
                let checks: Vec<String> = v
                    .tuple_fields
                    .iter()
                    .enumerate()
                    .map(|(i, fty)| {
                        let ty = self.owned_type(fty);
                        self.eq_field_expr(&ty, &format!("_a_{i}"), &format!("_b_{i}"))
                    })
                    .collect();
                arms.push(format!(
                    ".{tag}({}) => match b {{ .{tag}({}) => {}, _ => false }}",
                    lhs_binds.join(", "),
                    rhs_binds.join(", "),
                    checks.join(" && ")
                ));
            } else {
                arms.push(format!(".{tag} => match b {{ .{tag} => true, _ => false }}"));
            }
        }
        self.helpers.insert(
            helper.clone(),
            format!("fn {helper}(a: {name}, b: {name}) -> bool {{ match a {{ {} }} }}", arms.join(", ")),
        );
        helper
    }

    fn blood_text_lit(&mut self, s: &str) -> String {
        if s.len() <= 23 {
            return format!("_BloodText.from_str({})", escape_slime_string(s));
        }
        let id = if let Some(&id) = self.static_text_ids.get(s) {
            id
        } else {
            let id = (self.static_texts.len() + 1) as u32;
            self.static_texts.push(s.to_owned());
            self.static_text_ids.insert(s.to_owned(), id);
            id
        };
        format!("_BloodText.from_static({id}u32, {}usize)", s.len())
    }

    pub(super) fn propagates_visitor_failure(&self, expr: &Expr) -> bool {
        let Expr::Call { args, .. } = expr else {
            return false;
        };
        let Some((_, _, Expr::Closure { body, .. })) = args.last() else {
            return false;
        };
        let Some(err) = self.infer_closure_error(body) else {
            return false;
        };
        self.current_failure.as_deref() == Some(err.as_str())
    }

    fn match_scrutinee_or_clone(&mut self, scrutinee: &Expr, expected_ty: Option<&str>) -> String {
        if let Expr::Ident(name, _) = scrutinee {
            let sname = safe_ident(name);
            if self.reused_matches.contains(&sname) {
                if let Some(ty) = self.lookup_type(&sname) {
                    let non_copy_opt = ty
                        .strip_prefix("Option<")
                        .and_then(|s| s.strip_suffix('>'))
                        .is_some_and(|inner| {
                            !is_int_type_name(inner)
                                && !is_float_type_name(inner)
                                && !matches!(inner, "bool" | "char" | "str")
                                && !self.copy_records.contains(inner)
                        });
                    if !self.copy_records.contains(&ty)
                        && (non_copy_opt
                            || self.aggregates.get(&ty).is_some_and(|e| !derives_copy(&e.attrs)))
                    {
                        return self.clone_value(&ty, &sname);
                    }
                }
            }
        }
        self.match_subject(scrutinee, expected_ty)
    }

    fn emit_fn(&mut self, f: &FnDecl, receiver_type: Option<&str>) {
        let required = receiver_type == Some("Self") && f.body.is_none();
        if !required {
            self.em.enter_fn(safe_ident(&f.name));
        }
        self.emit_definition(f, receiver_type);
        if !required {
            let name = f.name.rsplit('.').next().unwrap_or(&f.name);
            self.em
                .exit_fn(f.line, self.in_test_file && name.starts_with("test_"));
        }
    }

    fn emit_definition(&mut self, f: &FnDecl, receiver_type: Option<&str>) {
        let in_impl = receiver_type.is_some();
        let required = receiver_type == Some("Self") && f.body.is_none();
        let method = f.name.rsplit_once('.').filter(|(owner, _)| {
            !in_impl
                && (self.defaults.contains_key(&safe_ident(owner))
                    || self.variants.values().any(|owners| owners.contains(*owner)))
        });
        let fname = safe_ident(method.map_or(&f.name, |(_, name)| name));
        let mut receiver = None;
        let mut generics = f.generics.clone();
        // Split decode-capable `std.Json` bounds so write-only `Json` types like `str` and `Vec<u8>` work cleanly.
        let uses_decode = |name: &str| {
            matches!(
                (f.name.rsplit('.').next().unwrap_or(&f.name), name),
                ("receive_one_typed" | "request" | "request_into", "R")
                    | ("decode_params" | "decode_result", "P" | "T")
            ) || f
                .body
                .as_ref()
                .is_some_and(|stmts| stmts_call_decode(stmts, name))
        };
        for g in &mut generics {
            if let Some((name, bound)) = g.split_once(':') {
                let name = name.trim();
                let parts: Vec<&str> = bound.split('+').map(str::trim).collect();
                if parts.iter().any(|b| matches!(*b, "std.Json" | "Json")) && uses_decode(name) {
                    let mapped: Vec<String> = parts
                        .iter()
                        .map(|b| if matches!(*b, "std.Json" | "Json") { "Json + FromJson".to_owned() } else { (*b).to_owned() })
                        .collect();
                    *g = format!("{name}: {}", mapped.join(" + "));
                }
            }
        }
        self.json_params = generics
            .iter()
            .filter_map(|g| {
                let (name, bound) = g.split_once(':')?;
                bound
                    .split('+')
                    .any(|b| matches!(b.trim(), "std.Json" | "Json"))
                    .then(|| name.trim().to_owned())
            })
            .collect();
        if !self.json_params.is_empty() {
            self.declare_pull();
        }
        let mut owner_ty = None;
        if let Some((owner, _)) = method {
            let mut params = Vec::new();
            let mut instance = safe_ident(owner);
            if let Some(ty @ TypeExpr::Path { segments, args }) =
                f.params.first().and_then(|p| p.ty.as_ref())
            {
                if segments.join(".") == owner {
                    instance = self.fmt_type(ty);
                    owner_ty = Some(instance.clone());
                    let arguments = args
                        .iter()
                        .map(|arg| self.fmt_type(arg))
                        .collect::<BTreeSet<_>>();
                    generics.retain(|param| {
                        let name = param.split(':').next().unwrap_or(param);
                        if arguments.contains(name) {
                            params.push(param.clone());
                            return false;
                        }
                        true
                    });
                }
            }
            self.em
                .writeln(&format!("impl{} {instance} {{", type_args(&params)));
            self.em.indent += 1;
        }

        if has_attr(&f.attrs, "export") && !in_impl {
            self.em.writeln("@export");
        }
        let limits = self.runtime_limits(f);

        let vis = if f.is_pub { "pub " } else { "" };
        // The calling benchmark harness owns the clock and decides when
        // a batch is complete. Preserve every step through a driver bound.
        if f.params
            .iter()
            .filter_map(|p| p.ty.as_ref())
            .any(|t| self.fmt_type(t) == "perf.Bencher")
        {
            self.declare(
                "bench_driver",
                "pub trait _BloodBenchDriver { fn step(mut self) -> bool }",
            );
            generics.push("_BloodBench: _BloodBenchDriver".into());
        }
        let gens = if generics.is_empty() {
            String::new()
        } else {
            format!("<{}>", generics.join(", "))
        };
        let mut params_out = Vec::new();
        let mut forward = Vec::new();
        let mut scope = BTreeMap::new();
        let mut pre_mut = f.body.as_ref().map(|b| self.collect_mut_locals(b)).unwrap_or_default();

        for (idx, p) in f.params.iter().enumerate() {
            let pname = safe_ident(&p.name);
            let mut pmut = p.is_mut;
            if let Some(ty) = &p.ty {
                let ts = if p.is_mut {
                    self.owned_type(ty)
                } else {
                    self.fmt_type(ty)
                };
                let ts = if ts == "perf.Bencher" {
                    "_BloodBench".into()
                } else {
                    ts
                };
                // Blood allows `let`/`param` mutation on slice/Vec handles and SoA views.
                if pre_mut.contains(&pname) && (ts.starts_with('[') || ts.starts_with("Vec<") || ts.ends_with("SoA")) {
                    pmut = true;
                }
                self.declare_type(&ts);
                let concrete = if ts == "Self" {
                    receiver_type.unwrap_or(&ts).to_owned()
                } else {
                    ts.clone()
                };
                scope.insert(pname.clone(), concrete);
                let kw = if p.is_take {
                    "take "
                } else if pmut {
                    "mut "
                } else {
                    ""
                };
                if idx == 0
                    && (receiver_type.is_some() && ts == "Self"
                        || receiver_type == Some(&ts)
                        || owner_ty.as_ref() == Some(&ts))
                {
                    params_out.push(format!("{kw}self"));
                    receiver = Some(pname);
                } else {
                    forward.push(format!("{kw}{pname}"));
                    let default = p.default.as_ref()
                        .map(|value| format!(" = {}", self.render_expr(value, Some(&ts))))
                        .unwrap_or_default();
                    let view = if ts == "BigInt" && kw.is_empty() { "view " } else { "" };
                    params_out.push(format!("{kw}{pname}: {view}{ts}{default}"));
                }
            } else {
                let kw = if pmut { "mut " } else { "" };
                forward.push(format!("{kw}{pname}"));
                params_out.push(format!("{kw}{pname}"));
            }
        }

        // Convert Blood `fails { E }` to Slime `Result<T, E>`.
        let ok_ty = f
            .ret_ty
            .as_ref()
            .map(|t| self.result_type(t,f.ret_view))
            .unwrap_or_else(|| "()".to_owned());
        self.declare_type(&ok_ty);
        let ok_ty = if (in_impl || owner_ty.is_some())
            && f.ret_view
            && !ok_ty.starts_with('[')
            && !ok_ty.starts_with("Option<")
            && ok_ty != "str"
        {
            format!("view {ok_ty}")
        } else {
            ok_ty
        };
        let (ret_clause, in_fails) = if !f.fails.is_empty() {
            self.em.result_conversions += 1;
            for failure in &f.fails { self.standard_error(failure); }
            let err_ty = if f.fails.len() == 1 {
                leaf_error_type(&f.fails[0])
            } else {
                let errors=f.fails.iter().map(|s| leaf_error_type(s)).collect::<Vec<_>>();
                let id = self.error_sum(&errors);
                self.error_union=Some((id.clone(),errors));
                id
            };
            self.current_failure=Some(err_ty.clone());
            (format!(" -> Result<{ok_ty}, {err_ty}>"), true)
        } else if ok_ty == "()" {
            (String::new(), false)
        } else {
            (format!(" -> {ok_ty}"), false)
        };

        let borrowed = ok_ty.starts_with('[') && !ok_ty.contains(';')
            || (ok_ty.starts_with('(') && ok_ty.contains('[') && !ok_ty.contains(';'))
            || ok_ty.starts_with("Option<[") && !ok_ty.contains(';')
            || self
                .struct_fields
                .iter()
                .any(|((owner,field), t)| owner == &ok_ty && !self.writeback.get(owner).is_some_and(|p|p.omits(field)) && t.starts_with('[') && !t.contains(';'));
        let ret_clause = if !required && (f.ret_view || borrowed) {
            let source = if !f.origins.is_empty() {
                f.origins.iter().map(|origin|{
                    let id=safe_ident(origin);
                    if receiver.as_ref()==Some(&id) {"self".into()} else {id}
                }).collect::<Vec<String>>().join(", ")
            } else {
                let mut owners = Vec::new();
                if receiver.is_some()
                    && !owner_ty
                        .as_ref()
                        .is_some_and(|t| self.copy_records.contains(t))
                {
                    owners.push("self".to_string());
                }
                for p in &f.params {
                    let id = safe_ident(&p.name);
                    if receiver.as_ref() == Some(&id) {
                        continue;
                    }
                    let text = f.ret_view
                        && ok_ty == "str"
                        && p.ty.as_ref().is_some_and(|t| self.fmt_type(t) == "str");
                    if text || (borrowed && matches!(p.ty, Some(TypeExpr::Slice(_)))) {
                        owners.push(id);
                    }
                }
                if owners.is_empty() {
                    if receiver.is_some() {
                        owners.push("self".to_owned());
                    } else if let Some(p) = f.params.first() {
                        owners.push(safe_ident(&p.name));
                    }
                }
                owners.join(", ")
            };
            if source.is_empty() {
                ret_clause
            } else {
                format!("{ret_clause} from {source}")
            }
        } else {
            ret_clause
        };
        let uses_clause = self.map_needs_clause(&f.needs);

        let cursor = self.cursor_arg(
            owner_ty.as_deref().or(receiver_type),
            receiver.as_deref(),
            &mut params_out,
            &mut forward,
        );
        let mut pull_params_saved = Vec::new();
        for (pname, ts) in scope.iter() {
            if ts == "_BloodJsonPull" {
                let src_name = format!("_blood_pull_src_{pname}");
                params_out.push(format!("{src_name}: [u8]"));
                forward.push(src_name.clone());
                pull_params_saved.push((pname.clone(), self.pull_sources.insert(pname.clone(), src_name)));
            }
        }
        let uses_crypto = f.needs.iter().any(|cap| cap == "crypto.Crypto" || cap == "Crypto");
        if uses_crypto {
            params_out.push("_blood_crypto: _BloodCryptoProvider".into());
            forward.push("_blood_crypto".into());
        }
        let signature = format!("{gens}({}){ret_clause}{uses_clause}", params_out.join(", "));
        if required {
            self.em.writeln(&format!("fn {fname}{signature}"));
            self.error_union = None;
            self.current_failure = None;
            return;
        }
        self.em.writeln(&format!("{vis}fn {fname}{signature} {{"));
        if !limits.is_empty() {
            // A wrapper covers every exit, including ? propagation and early returns.
            let inner = format!("_blood_budget_body_{fname}");
            let call = if receiver.is_some() {
                format!("self.{inner}")
            } else if let Some((owner, _)) = method {
                format!("{}.{inner}", safe_ident(owner))
            } else {
                inner.clone()
            };
            self.em.indent += 1;
            for limit in &limits {
                self.em.writeln(&limit.start());
            }
            self.em.writeln(&format!("let _blood_out = {call}({})", forward.join(", ")));
            for limit in &limits {
                self.em.writeln(&limit.check());
            }
            self.em.writeln("_blood_out");
            self.em.indent -= 1;
            self.em.writeln("}");
            self.em.writeln(&format!("fn {inner}{signature} {{"));
        }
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
            let prev_reads=std::mem::take(&mut self.read_params);
            let prev_mut = std::mem::replace(&mut self.mut_locals, pre_mut);
            let prev_reused = std::mem::replace(
                &mut self.reused_matches,
                f.body
                    .as_ref()
                    .map(|b| collect_reused_matches(b))
                    .unwrap_or_default(),
            );
            let prev_ret = self.cur_ret_ty.replace(ok_ty);
            self.borrowed_methods.set_bounds(&f.generics);
            let prev_aliases = std::mem::take(&mut self.view_aliases);
            if let Some((key, loan)) = cursor {
                self.view_aliases.insert(key, loan);
            }
            if let Some(name) = receiver {
                self.view_aliases.insert(name, View::Alias("self".into()));
            }
            for p in &f.params {
                let name=safe_ident(&p.name);
                if !p.is_take && !p.is_mut { self.read_params.insert(name.clone()); }
                if p.is_take && self.mut_locals.contains(&name) {
                    let source = self
                        .view_aliases
                        .get(&name)
                        .map_or_else(|| name.clone(), View::value);
                    self.em
                        .writeln(&format!("let mut _blood_owned_{name} = {source}"));
                    self.view_aliases
                        .insert(name.clone(), View::Alias(format!("_blood_owned_{name}")));
                }
            }
            let outer_pool = std::mem::replace(
                &mut self.pool_in_scope,
                f.needs.iter().any(|cap| cap == "std.tasks.Tasks"),
            );
            let outer_crypto = if uses_crypto {
                self.active_crypto_provider.replace("_blood_crypto".into())
            } else {
                self.active_crypto_provider.clone()
            };
            self.wrapping_ops = is_overflow_wrap(&f.attrs);
            self.in_fails_fn = in_fails;
            self.local_types.push(scope);

            let unit = self.cur_ret_ty.as_deref() == Some("()");
            self.emit_stmts(body, !unit && (f.ret_ty.is_some() || in_fails));
            if unit && in_fails && !matches!(body.last(), Some(Stmt::Return(..) | Stmt::Fail(..))) {
                self.em.writeln("Ok(())");
            }

            self.local_types.pop();
            self.pool_in_scope = outer_pool;
            self.active_crypto_provider = outer_crypto;
            self.wrapping_ops = prev_wrap;
            self.in_fails_fn = prev_fails;
            self.read_params=prev_reads;
            self.mut_locals = prev_mut;
            self.reused_matches = prev_reused;
            self.cur_ret_ty = prev_ret;
            self.view_aliases = prev_aliases;
            self.borrowed_methods.set_bounds(&[]);
        }

        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        if method.is_some() {
            self.em.indent -= 1;
            self.em.writeln("}");
        }
        self.error_union=None;
        self.current_failure=None;
        for (k, prev) in pull_params_saved {
            if let Some(p) = prev { self.pull_sources.insert(k, p); }
            else { self.pull_sources.remove(&k); }
        }

    }

    fn result_type(&self, ty:&TypeExpr, view:bool) -> String {
        if view { return self.fmt_type(ty); }
        if self.compact_text {
            let rendered = self.fmt_type(ty);
            if rendered == "Option<str>" { return "Option<_BloodText>".into(); }
            if let Some(inner) = rendered.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                let mapped: Vec<String> = type_components(inner)
                    .map(|part| match part.trim() {
                        "str" => "_BloodText".to_owned(),
                        "Option<str>" => "Option<_BloodText>".to_owned(),
                        other => other.to_owned(),
                    })
                    .collect();
                if mapped.iter().any(|p| p == "_BloodText" || p == "Option<_BloodText>") {
                    return format!("({})", mapped.join(", "));
                }
            }
        }
        self.owned_type(ty)
    }

    fn owned_type(&self, ty: &TypeExpr) -> String {
        let ty = self.fmt_type(ty);
        if self.compact_text {
            match ty.as_str() {
                "str" => "_BloodText".into(),
                "Option<str>" => "_BloodOptionalText".into(),
                "Vec<String>" => "Vec<_BloodText>".into(),
                other if other.starts_with("Option<(") && other.ends_with(")>") => {
                    let inner = &other[8..other.len() - 2];
                    let parts: Vec<String> = type_components(inner)
                        .map(|p| if p.trim() == "str" { "_BloodText".to_owned() } else { p.trim().to_owned() })
                        .collect();
                    format!("Option<({})>", parts.join(", "))
                }
                _ => ty,
            }
        } else {
            match ty.as_str() {
                "str" => "String".into(),
                "Option<str>" => "Option<String>".into(),
                other if other.starts_with("Option<(") && other.ends_with(")>") => {
                    let inner = &other[8..other.len() - 2];
                    let parts: Vec<String> = type_components(inner)
                        .map(|p| if p.trim() == "str" { "String".to_owned() } else { p.trim().to_owned() })
                        .collect();
                    format!("Option<({})>", parts.join(", "))
                }
                _ => ty,
            }
        }
    }

    // Plain () is the return of a procedure. Slime forbids it in a Vec,
    // so give data-bearing generic slots a distinct singleton type.
    fn type_argument(&self, ty: &TypeExpr) -> String {
        if matches!(ty, TypeExpr::Unit) {
            "_BloodUnit".to_owned()
        } else {
            self.fmt_type(ty)
        }
    }

    fn fmt_type(&self, ty: &TypeExpr) -> String {
        let rendered = fmt_scoped_type(ty, self.namespace, &self.nested);
        if self.compact_text && rendered == "Vec<String>" {
            "Vec<_BloodText>".into()
        } else {
            rendered
        }
    }

    fn bind_local(&mut self, name: &str, ty: String) {
        self.read_params.remove(name);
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
        let aliases = self.view_aliases.clone();
        let reads = self.read_params.clone();
        let outer_mut = self.mut_locals.clone();
        let writes = self.collect_mut_locals(stmts);
        for (idx, stmt) in stmts.iter().enumerate() {
            if let (
                Stmt::Defer(defer_expr, defer_line),
                [Stmt::Expr(Expr::TryQ(call_expr, _)), assign_stmt],
            ) = (stmt, &stmts[idx + 1..])
            {
                if matches!(assign_stmt, Stmt::Assign { .. }) {
                    self.em.flush_comments_before(*defer_line);
                    let call_s = self.fallible_expr(call_expr);
                    let assign_s = {
                        let out = std::mem::take(&mut self.em.out);
                        self.emit_stmt(assign_stmt, false);
                        std::mem::replace(&mut self.em.out, out)
                    };
                    let defer_s = self.render_expr(defer_expr, None);
                    self.em.writeln(&format!(
                        "let _blood_defer_res = match {call_s} {{ Ok(_ok) => {{ {}\nOk(_ok) }}, Err(_e) => Err(_e) }}",
                        assign_s.trim()
                    ));
                    self.em.writeln(&defer_s);
                    self.em.writeln("return _blood_defer_res");
                    break;
                }
            }
            if let Stmt::Let {
                pat: Pattern::Ident(name),
                ..
            } = stmt
            {
                let id = safe_ident(name);
                // An earlier sibling block can bind a different owner
                // with this name. Only local writes require mutation.
                if !writes.contains(&id) {
                    self.mut_locals.remove(&id);
                }
            }
            if self.emit_conditional_loan(stmt) { continue; }
            let is_last = idx + 1 == stmts.len();
            self.emit_stmt(stmt, is_last && wrap_tail_ok);
        }
        self.view_aliases = aliases;
        self.read_params = reads;
        self.mut_locals = outer_mut;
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
                fallback,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if let Pattern::Assert(checked) = pat {
                    self.checked_binding(checked, init);
                    return;
                }
                if let Some(other) = fallback {
                    let mut pattern = self.render_pattern(pat);
                    let mut effective_pat = pat.clone();
                    if matches!(pat, Pattern::Variant { name, .. } if name == "Ok")
                        && self
                            .infer_expr_type(init)
                            .is_some_and(|t| t.starts_with("Option<"))
                    {
                        pattern = render_option_pat(&pattern);
                        if let Pattern::Variant { name, .. } = &mut effective_pat {
                            *name = "Some".to_owned();
                        }
                    }
                    if let Expr::Unary("try", e, _) = init {
                        if matches!(e.as_ref(), Expr::Call{callee,..} if matches!(callee.as_ref(),Expr::Field(_,name,_) if name=="pop")) {
                            pattern = render_option_pat(&pattern);
                        }
                    }
                    if let Pattern::Variant {args, ..} = pat {
                        if let [Pattern::Ident(binding)] = args.as_slice() {
                            let id = safe_ident(binding);
                            if self.mut_locals.contains(&id) {
                                pattern = pattern.replace(&format!("({id})"), &format!("(mut {id})"));
                            }
                        }
                    }
                    let value = self.render_expr(init, None);
                    let value = if self.infer_expr_type(init).as_deref() == Some("_BloodOptionalText") {
                        format!("{value}.view()")
                    } else {
                        value
                    };
                    let body = self.render_inline_block(other);
                    self.em.writeln(&format!("let {pattern} = {value} else {{ {body} }}"));
                    let ty = self.infer_expr_type(init);
                    let mut bindings=BTreeMap::new();
                    bind_match_pat_type(&effective_pat,ty.as_deref(),&mut bindings);
                    self.bind_record_fields(&effective_pat,ty.as_deref(),&mut bindings);
                    if let Some(scope) = self.local_types.last_mut() {
                        scope.extend(bindings);
                    }
                    return;
                }
                if let Pattern::Ident(binding) = pat {
                    let id = safe_ident(binding);
                    if self.cursor_init(&id,init) {return;}
                    if self.bind_receiver_view(&id,init) || self.bind_index_loan(&id, init, *line) || self.bind_range_choice(&id, init, *line) { return; }
                    if let Expr::Array(values,_) = init {
                        if let Some(annotation @ TypeExpr::Array(elem,_)) = ty {
                            if let TypeExpr::Tuple(cols)=elem.as_ref() {
                                if self.bind_tuple_text(&id,annotation,cols,values) { return; }
                            }
                            if matches!(elem.as_ref(), TypeExpr::Slice(_))
                                && self.bind_slice_row(&id, annotation, elem, values)
                            {
                                return;
                            }
                        }
                        let text_array = matches!(ty,Some(TypeExpr::Array(elem,_)) if self.fmt_type(elem)=="str");
                        if (ty.is_none() || text_array) && !self.mut_locals.contains(&id) {
                            if let Some((storage,refs))=self.text_row(&id, values) {
                                for binding in storage {self.em.writeln(&binding);}
                                let declared = ty.as_ref().map(|t|self.fmt_type(t));
                                let annotation = declared.as_ref().map_or_else(String::new, |t|format!(": {t}"));
                                self.em.writeln(&format!("let {id}{annotation} = {refs}"));
                                self.bind_local(&id, declared.unwrap_or_else(|| "[str]".into()));
                                return;
                            }
                        }
                    }
                    if let Some((setup, range, ty)) = self.mutable_range(&id, init) {
                        self.bind_local(&id, ty);
                        self.view_aliases.insert(id, range);
                        self.em.writeln(&setup);
                        return;
                    }
                    // Lower `let sb = p.read_str_bytes(mut scratch)?` via length return so Slime
                    // does not treat `p` as holding a borrowed view of `scratch`.
                    let (call_expr, is_try) = match init {
                        Expr::TryQ(inner, _) => (inner.as_ref(), true),
                        other => (other, false),
                    };
                    if let Expr::Call { callee, args, .. } = call_expr {
                        if let Expr::Field(pull, meth, _) = callee.as_ref() {
                            if meth == "read_str_bytes" && args.len() == 1 {
                                let pull_s = self.render_expr(pull, None);
                                let Some(src_s) = self.pull_sources.get(&pull_s).cloned() else {
                                    self.em.diag(
                                        "M_BLOOD_JSON_PULL_SRC",
                                        *line,
                                        "cannot determine source slice for std.json.Pull.read_str_bytes",
                                    );
                                    return;
                                };
                                let scratch_s = self.render_expr(&args[0].2, None);
                                let q = if is_try { "?" } else { "" };
                                let n_var = format!("_blood_sb_len_{line}");
                                if is_try {
                                    self.em.writeln(&format!(
                                        "let {n_var} = {pull_s}.read_str_bytes_len({src_s}, mut {scratch_s}){q}"
                                    ));
                                    self.em.writeln(&format!(
                                        "let {id}: [u8] = {scratch_s}.as_slice()[..{n_var}]"
                                    ));
                                } else {
                                    self.em.writeln(&format!(
                                        "let {id}: Result<usize, _BloodJsonBad> = {pull_s}.read_str_bytes_len({src_s}, mut {scratch_s})"
                                    ));
                                }
                                self.bind_local(&id, if is_try { "[u8]".into() } else { "Result<usize, _BloodJsonBad>".into() });
                                return;
                            }
                        }
                    }
                }
                // Collapse `let cols: Particle.SoA.View = world.view_of_mut()` into zero-copy alias.
                if let (Pattern::Ident(vname), Expr::Call { callee, args, .. }) = (pat, init) {
                    if args.is_empty() {
                        if let Expr::Field(base, meth, _) = callee.as_ref() {
                            if matches!(meth.as_str(), "view_of" | "view_of_mut") {
                                if let Expr::Ident(target, _) = base.as_ref() {
                                    let tname = safe_ident(target);
                                    if self.lookup_type(&tname).is_some_and(|t| t.ends_with("SoA")) {
                                        let v = safe_ident(vname);
                                        self.view_aliases.insert(v.clone(), View::Alias(tname.clone()));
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
                let ty_s = ty.as_ref().map(|t| {
                    if self.fmt_type(t)=="str" && self.infer_expr_type(init).as_deref()==Some("String") {
                        return "String".into();
                    }
                    if self.compact_text && self.fmt_type(t)=="str" && matches!(self.infer_expr_type(init).as_deref(), Some("_BloodText")) {
                        return "_BloodText".into()
                    }
                    if self.compact_text && self.fmt_type(t)=="Option<str>" {
                        if self.infer_expr_type(init).as_deref() == Some("Option<_BloodText>") {
                            return "Option<_BloodText>".into();
                        }
                        if matches!(init, Expr::If { then_body, .. } if then_body.iter().any(|s| matches!(s, Stmt::Let { init: Expr::TryQ(..), .. } | Stmt::Let { init: Expr::Catch(..), .. }))) {
                            return "_BloodOptionalText".into();
                        }
                    }
                    if self.compact_text {
                        let ft = self.fmt_type(t);
                        if ft.starts_with("Option<(") && ft.ends_with(")>") && ft.contains("str") {
                            return self.owned_type(t);
                        }
                    }
                    if self.compact_text && self.fmt_type(t)=="str" && matches!(init, Expr::Catch(scrut, ..) if intrinsics::path(match scrut.as_ref() { Expr::Call { callee, .. } => callee, other => other }).as_deref() == Some("std.json.Pull.read_str") || matches!(scrut.as_ref(), Expr::Call { callee, .. } if matches!(callee.as_ref(), Expr::Field(_, m, _) if m == "read_str"))) {
                        return "_BloodText".into();
                    }
                    if matches!(pat, Pattern::Ident(name) if self.mut_locals.contains(&safe_ident(name))) {
                        self.result_type(t, false)
                    } else { self.fmt_type(t) }
                });
                let ty_s=ty_s.or_else(|| {
                    if matches!(pat,Pattern::Ident(name) if self.mut_locals.contains(&safe_ident(name))) && matches!(init,Expr::Str(..)) {
                        Some("String".into())
                    } else {None}
                });
                let map=ty_s.as_deref().and_then(|t| self.record_map(t));
                let ty_s=map.or(ty_s);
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
                        self.view_aliases.remove(&sname);
                        self.pull_sources.remove(&sname);
                        if let Expr::Call { callee, args, .. } = init {
                            if intrinsics::path(callee).as_deref() == Some("std.json.Pull.with_surrogates") {
                                if let Some(first) = args.first() {
                                    let src_s = self.render_expr(&first.2, Some("[u8]"));
                                    if matches!(&first.2, Expr::Ident(..)) {
                                        self.pull_sources.insert(sname.clone(), src_s);
                                    } else {
                                        let src_var = format!("_blood_pull_src_{sname}_{line}");
                                        self.em.writeln(&format!("let {src_var}: [u8] = {src_s}"));
                                        self.pull_sources.insert(sname.clone(), src_var);
                                    }
                                }
                            }
                        } else if let Expr::Ident(rhs, _) = init {
                            if let Some(src) = self.pull_sources.get(&safe_ident(rhs)).cloned() {
                                self.pull_sources.insert(sname.clone(), src);
                            }
                        }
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
                        let ret_parts = ty_s
                            .clone()
                            .or_else(|| self.infer_expr_type(init))
                            .and_then(|t| {
                                t.strip_prefix('(')
                                    .and_then(|s| s.strip_suffix(')'))
                                    .map(|inner| type_components(inner).map(str::to_owned).collect::<Vec<_>>())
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
                        let annotation = ty_s.map(|t| format!(": {t}")).unwrap_or_default();
                        self.em.writeln(&format!(
                            "let ({}){annotation} = {init_s}",
                            parts.join(", ")
                        ));
                    }
                    other => {
                        let rendered = if let Pattern::Record { path, fields, rest } = other {
                            let head = self.record_pattern_head(path);
                            let mut parts = fields
                                .iter()
                                .map(|(name, pat)| {
                                    let field = safe_ident(name);
                                    let kw = match pat {
                                        Pattern::Ident(n) if self.mut_locals.contains(&safe_ident(n)) => "mut ",
                                        _ => "",
                                    };
                                    let binding = self.render_pattern(pat);
                                    if binding == field {
                                        format!("{kw}{field}")
                                    } else {
                                        format!("{field}: {kw}{binding}")
                                    }
                                })
                                .collect::<Vec<_>>();
                            if *rest {
                                parts.push("..".into());
                            }
                            format!("{head} {{ {} }}", parts.join(", "))
                        } else {
                            self.render_pattern(other)
                        };
                        self.em.writeln(&format!("let {rendered} = {init_s}"));
                        let bound_ty = ty_s.or_else(|| self.infer_expr_type(init));
                        let mut bindings = BTreeMap::new();
                        bind_match_pat_type(other, bound_ty.as_deref(), &mut bindings);
                        self.bind_record_fields(other, bound_ty.as_deref(), &mut bindings);
                        if let Some(scope) = self.local_types.last_mut() {
                            scope.extend(bindings);
                        }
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
                if self.emit_chosen_write(stmt,target) {return;}
                let target_ty = self.infer_expr_type(target);
                let lhs = self.render_expr(target, None);
                let rhs = if matches!(*op, "<<=" | ">>=") {
                    self.render_shift_count(value)
                } else {
                    self.render_expr(value, target_ty.as_deref())
                };
                let wrapping =
                    self.wrapping_ops && !matches!(target_ty.as_deref(), Some("f32" | "f64"));
                if *op == "+=" && wrapping {
                    self.em.writeln(&format!("{lhs} = {lhs}.wrapping_add({rhs})"));
                } else if *op == "-=" && wrapping {
                    self.em.writeln(&format!("{lhs} = {lhs}.wrapping_sub({rhs})"));
                } else if *op == "*=" && wrapping {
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
                        if self.in_fails_fn && !self.is_direct_crypto_result(e) {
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
                let mut s = self.render_expr(expr, None);
                if self.in_test_body {
                    self.em.writeln(&format!("let _ = {s}"));
                    self.em.writeln("assert false");
                    self.em.writeln("return");
                    return;
                }
                if let Some((id,errors))=&self.error_union {
                    let enum_base = id.split('<').next().unwrap_or(id);
                    if let Some(ty)=self.infer_expr_type(expr).filter(|t|errors.contains(t)) {
                        s=format!("{enum_base}.From_{ty}({s})");
                    } else if let Expr::DotVariant { name, owner: None, .. } = expr {
                        let vname = safe_ident(name);
                        let matched = self.variants.get(&vname).and_then(|owners| {
                            errors.iter().find(|e| owners.contains(*e))
                        });
                        if let Some(owner) = matched {
                            let inner = s.strip_prefix('.').map(|r| format!("{owner}.{r}")).unwrap_or(s);
                            s = format!("{enum_base}.From_{owner}({inner})");
                        } else {
                            self.em.diag("M_BLOOD_MULTI_FAILS",*line,"cannot determine error union variant");
                        }
                    } else {
                        self.em.diag("M_BLOOD_MULTI_FAILS",*line,"cannot determine error union variant");
                    }
                }
                self.em.writeln(&format!("return Err({s})"));
            }
            Stmt::Break(value,line) => {
                self.em.flush_comments_before(*line);
                if let Some(value)=value {
                    let result=self.render_expr(value,None);
                    self.em.writeln(&format!("break {result}"));
                } else {self.em.writeln("break");}
            }
            Stmt::Continue(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("continue");
            }
            Stmt::ErrDefer(expr, line) => {
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("errdefer {s}"));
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
                exhausted,
                consuming,
                ty,
                is_mut,
                var,
                iter,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let vname = match var {
                    Pattern::Ident(name) => safe_ident(name),
                    Pattern::Wild => "_".to_owned(),
                    _ => format!("_blood_row_{line}"),
                };
                let mut declared = ty.as_ref().map(|t| self.fmt_type(t));
                if let Some(done)=exhausted {
                    let Expr::Binary(op @ (".." | "..="),lo,hi,_)=iter else {
                        self.em.diag("M_BLOOD_FOR_ELSE",*line,"value loop requires a counted range");
                        return;
                    };
                    let ty=declared.or_else(|| self.infer_for_var_type(iter)).unwrap_or_else(|| "u64".into());
                    let lo=self.render_expr(lo,Some(&ty));
                    let hi=self.render_expr(hi,Some(&ty));
                    let cmp = if *op == "..=" { ">" } else { ">=" };
                    let result=self.render_inline_block(done);
                    let index=format!("_blood_counter_{line}");
                    self.em.writeln(&format!("let mut {index}: {ty} = {lo}"));
                    self.em.writeln(&format!("let {index}_end: {ty} = {hi}"));
                    self.em.writeln("loop {");
                    self.em.indent+=1;
                    self.em.writeln(&format!("if {index} {cmp} {index}_end {{ break {{ {result} }} }}"));
                    self.em.writeln(&format!("let {vname} = {index}"));
                    self.em.writeln(&format!("{index} += 1{ty}"));
                    self.local_types.push(BTreeMap::new());
                    self.bind_local(&vname,ty);
                    self.emit_stmts(body,false);
                    self.local_types.pop();
                    self.em.indent-=1;
                    self.em.writeln("}");
                    return;
                }
                if *is_mut {
                    if let Expr::Ident(id, _) = iter {
                        if let Some(View::Range(prefix)) = self.view_aliases.get(&safe_ident(id)).cloned() {
                            let index = format!("_blood_index_{line}");
                            self.em.writeln(&format!("for {index} in {prefix}_lo..{prefix}_hi {{"));
                            self.em.indent += 1;
                            self.local_types.push(BTreeMap::new());
                            if let Some(t) = declared.or_else(|| self.infer_for_var_type(iter)) {
                                self.bind_local(&vname, t);
                            }
                            let saved = self.view_aliases.insert(vname.clone(), View::Alias(format!("{prefix}[{index}]")));
                            self.emit_stmts(body, false);
                            if let Some(s) = saved { self.view_aliases.insert(vname, s); }
                            else { self.view_aliases.remove(&vname); }
                            self.local_types.pop();
                            self.em.indent -= 1;
                            self.em.writeln("}");
                            return;
                        }
                    }
                }
                let iter_s = if let Some((storage,refs))=match iter {
                    Expr::Array(values,_) if !*consuming && !*is_mut=>self.text_row(&vname,values),
                    _=>None
                } {
                    for binding in storage { self.em.writeln(&binding); }
                    declared=Some("str".into());
                    refs
                } else if !*consuming
                    && !*is_mut
                    && matches!(iter,Expr::Field(base,_,_) if matches!(base.as_ref(),Expr::Index(..)))
                    && self
                        .infer_expr_type(iter)
                        .is_some_and(|ty| ty.starts_with("Vec<"))
                {
                    format!("{}.as_slice()", self.render_expr(iter, None))
                } else {
                    self.render_for_iter(iter, declared.as_deref())
                };
                let mut_kw = if *is_mut { "mut " } else { "" };
                if *consuming && self.infer_expr_type(iter).is_some_and(|ty| ty.starts_with("Vec<")) {
                    // Reverse once so pop yields owned elements in the source order,
                    // without allocating or duplicating a non-copy element.
                    let rest = format!("_blood_rest_{line}");
                    self.em.writeln(&format!("let mut {rest} = {iter_s}"));
                    self.em.writeln(&format!("{rest}.reverse()"));
                    self.em.writeln("loop {");
                    self.em.indent += 1;
                    self.em.writeln(&format!("let Some({vname}) = {rest}.pop() else {{ break }}"));
                } else {
                    self.em.writeln(&format!("for {mut_kw}{vname} in {iter_s} {{"));
                    self.em.indent += 1;
                }
                self.local_types.push(BTreeMap::new());
                if !matches!(var, Pattern::Ident(_) | Pattern::Wild) {
                    self.em.writeln(&format!("let {} = {vname}", self.render_pattern(var)));
                }
                if let Some(elem_ty) = declared.or_else(|| self.infer_for_var_type(iter)) {
                    if let Some(scope) = self.local_types.last_mut() {
                        bind_match_pat_type(var,Some(&elem_ty),scope);
                    }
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
                if matches!(cond, Expr::Bool(true, _)) {
                    self.em.writeln("loop {");
                } else {
                    self.em.writeln(&format!("while {c} {{"));
                }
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
                if is_tail && self.in_fails_fn && !self.is_direct_crypto_result(expr) {
                    self.em.writeln(&format!("Ok({s})"));
                } else if !is_tail && self.in_fails_fn && self.propagates_visitor_failure(expr) {
                    self.em.writeln(&format!("{s}?"));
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
                if else_body.is_none() && matches!(cond.as_ref(),Expr::Binary("&&",..)) {
                    let mut parts=Vec::new();
                    split_and(cond,&mut parts);
                    if parts.iter().any(|p|matches!(p,Expr::Is(..))) {
                        for part in &parts {
                            let c=if let Expr::Is(value,pat,_) = part {
                                let scrut = self.render_expr(value, None);
                                let scrut = if self.infer_expr_type(value).as_deref() == Some("_BloodOptionalText") {
                                    format!("{scrut}.view()")
                                } else {
                                    scrut
                                };
                                format!("let {} = {scrut}",self.pattern_at(pat,self.infer_expr_type(value).as_deref()))
                            } else { self.render_expr(part,Some("bool")) };
                            self.em.writeln(&format!("if {c} {{"));
                            self.em.indent+=1;
                        }
                        self.local_types.push(BTreeMap::new());
                        self.emit_stmts(then_body,is_tail);
                        self.local_types.pop();
                        for _ in parts {
                            self.em.indent-=1;
                            self.em.writeln("}");
                        }
                        return;
                    }
                }
                let c = if let Expr::Is(value, pat, _) = cond.as_ref() {
                    let scrut = self.render_expr(value, None);
                    let scrut = if self.infer_expr_type(value).as_deref() == Some("_BloodOptionalText") {
                        format!("{scrut}.view()")
                    } else {
                        scrut
                    };
                    format!("let {} = {scrut}", self.pattern_at(pat,self.infer_expr_type(value).as_deref()))
                } else {
                    self.render_expr(cond, Some("bool"))
                };
                self.em.writeln(&format!("if {c} {{"));
                self.em.indent += 1;
                let mut scope=BTreeMap::new();
                if let Expr::Is(value,pat,_) = cond.as_ref() {
                    let ty=self.infer_expr_type(value);
                    bind_match_pat_type(pat,ty.as_deref(),&mut scope);
                    self.bind_record_fields(pat,ty.as_deref(),&mut scope);
                }
                self.local_types.push(scope);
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
                let s = self.match_scrutinee_or_clone(scrutinee, self.infer_expr_type(expr).as_deref());
                let is_checked_opt = is_checked_int_expr(scrutinee);
                let scrut_ty = self.infer_expr_type(scrutinee);
                let s = if scrut_ty.as_deref() == Some("_BloodOptionalText") {
                    format!("{s}.view()")
                } else {
                    s
                };
                self.em.writeln(&format!("match {s} {{"));
                self.em.indent += 1;
                let tail_ret = if is_tail { self.cur_ret_ty.clone() } else { None };
                for arm in arms {
                    let mut scope=BTreeMap::new();
                    bind_match_pat_type(&arm.pat,scrut_ty.as_deref(),&mut scope);
                    self.bind_record_fields(&arm.pat,scrut_ty.as_deref(),&mut scope);
                    let reads=self.read_params.clone();
                    if matches!(&arm.pat,Pattern::Record{..}) {
                        self.read_params.extend(scope.keys().cloned());
                    }
                    let mut_bindings = self.mutated_bindings(&arm.body, scope.keys());
                    self.local_types.push(scope);
                    let p = if is_checked_opt {
                        render_option_pat(&self.render_pattern(&arm.pat))
                    } else {
                        self.pattern_at(&arm.pat,scrut_ty.as_deref())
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
                            for name in &mut_bindings {
                                self.em.writeln(&format!("let mut {name} = {name}"));
                                self.read_params.remove(name);
                            }
                            self.emit_stmts(bstmts, is_tail);
                            self.em.indent -= 1;
                            self.em.writeln("},");
                        }
                        other => {
                            let b = self.render_arm(other, tail_ret.as_deref(), &mut_bindings);
                            if is_tail && self.in_fails_fn && !self.is_direct_crypto_result(other) {
                                self.em.writeln(&format!("{head} => Ok({b}),"));
                            } else {
                                self.em.writeln(&format!("{head} => {b},"));
                            }
                        }
                    }
                    self.local_types.pop();
                    self.read_params=reads;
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
            let c = if let Expr::Is(value, pat, _) = cond.as_ref() {
                let scrut = self.render_expr(value, None);
                let scrut = if self.infer_expr_type(value).as_deref() == Some("_BloodOptionalText") {
                    format!("{scrut}.view()")
                } else {
                    scrut
                };
                format!(
                    "let {} = {scrut}",
                    self.pattern_at(pat, self.infer_expr_type(value).as_deref()),
                )
            } else {
                self.render_expr(cond, Some("bool"))
            };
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

    fn render_for_iter(&mut self, iter: &Expr, declared: Option<&str>) -> String {
        if let Expr::Binary(op @ (".." | "..="), lo, hi, _) = iter {
            let hi_ty = self.infer_expr_type(hi);
            let lo_ty = self.infer_expr_type(lo);
            let target_ty = declared.or(lo_ty.as_deref()).or(hi_ty.as_deref()).or(Some("u64"));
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
            if let Some(ty) = self.infer_expr_type(lo) { return Some(ty); }
            return self.infer_expr_type(hi).or_else(|| self.infer_expr_type(lo)).or(Some("u64".into()));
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

    // When several enums use the same variant name, record payloads
    // distinguish their constructors even in an unannotated tuple or call.
    fn record_constructor(&self, path:&[String], fields:&[(String,Expr)], expected:Option<&str>)->Option<String>{
        if let Some(name)=self.record_name(path,expected){return Some(name)}
        let [prefix,name]=path else {return None;};
        if !prefix.is_empty() {return None;}
        let name=safe_ident(name);
        if name == "Other"
            && !self.variants.contains_key(&name)
            && fields.iter().any(|(n, _)| n == "code")
        {
            return Some("_BloodIoKind.Other".into());
        }
        if !self.variants.contains_key(&name)
            && expected.map_or(true, |e| e == "_BloodSimOp")
            && matches!(
                (name.as_str(), fields.len()),
                ("Link", 2) | ("Write", 2) | ("Remove", 1) | ("Rename", 2)
                    | ("Symlink", 2) | ("Pread", _) | ("Read", 1) | ("ReadAt", _)
                    | ("Stat", 1) | ("StatFd", 1) | ("Open", _) | ("Close", 1)
                    | ("Sync", 1) | ("Truncate", 2) | ("Exists", 1)
            )
        {
            return Some(format!("_BloodSimOp.{name}"));
        }
        let mut candidates=self.variants.get(&name)?.iter().filter_map(|owner|{
            let variant=self.aggregates.get(owner)?.variants.iter().find(|v|safe_ident(&v.name)==name)?;
            let same=fields.iter().all(|(n,_)|variant.struct_fields.iter().any(|f|f.name==*n))
                && variant.struct_fields.iter().all(|f|f.default.is_some()||fields.iter().any(|(n,_)|n==&f.name));
            same.then(||format!("{owner}.{name}"))
        });
        let only=candidates.next()?;
        candidates.next().is_none().then_some(only)
    }

    fn record_name(&self, path: &[String], expected_ty: Option<&str>) -> Option<String> {
        let path=path.strip_prefix(self.namespace).unwrap_or(path);
        if path.is_empty() { return expected_ty.map(str::to_owned); }
        let name = path.join(".");
        if self.nested.contains(&name) { return Some(safe_ident(&name)); }
        if path == ["std","json","Bad"] { return Some("_BloodJsonBad".into()); }
        if path == ["std", "u64", "Wide"] { return Some("_BloodWide".into()); }
        if path == ["std", "time", "Timestamp"] { return Some("_BloodTimestamp".into()); }
        if path == ["std", "sys", "IoError"] { return Some("_BloodIoError".into()); }
        if path == ["std", "log", "SpanContext"] { return Some("_BloodSpanContext".into()); }
        if path == ["std", "log", "Record"] { return Some("_BloodLogRecord".into()); }
        if let [scope, name] = path {
            if scope == "std" && matches!(name.as_str(),"Overflow"|"DivByZero"|"Malformed"|"NotFound") {
                return Some(name.clone());
            }
        }
        if let [prefix, variant] = path {
            if prefix.is_empty() {
                let name = safe_ident(variant);
                let owners = self.variants.get(&name)?;
                let owner = expected_ty.and_then(|ty| owners.get(ty))
                    .or_else(|| owners.first().filter(|_| owners.len() == 1))?;
                return Some(format!("{owner}.{name}"));
            }
        }
        Some(path.iter().map(|p| safe_ident(p)).collect::<Vec<_>>().join("."))
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::StructLit {
                path,
                fields,
                type_args,
                ..
            } => {
                let name = self.record_constructor(path, fields, None)?;
                if !type_args.is_empty() {
                    let args = type_args
                        .iter()
                        .map(|t| self.type_argument(t))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Some(format!("{name}<{args}>"));
                }
                if let Some((owner, variant)) = name.rsplit_once('.') {
                    if self.variants.get(variant).is_some_and(|names| names.contains(owner)) {
                        return Some(owner.to_owned());
                    }
                }
                Some(name)
            }
            Expr::Ident(n, _) => self.lookup_type(&safe_ident(n)),
            Expr::DotVariant {
                owner: Some(ty), ..
            } => Some(self.fmt_type(ty)),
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
            Expr::Str(_, _) => Some("str".into()),
            Expr::Format(..) => Some("String".into()),
            Expr::Tuple(values,_) => {
                let fields=values.iter().map(|v|self.infer_expr_type(v)).collect::<Option<Vec<_>>>()?;
                Some(format!("({})",fields.join(", ")))
            }
            Expr::Array(values, _) => values.iter().find_map(|v| self.infer_expr_type(v)).map(|ty| format!("[{ty}]")),
            Expr::Comprehension(value, _, _, _) => self.infer_expr_type(value).map(|ty| format!("Vec<{ty}>")),
            Expr::Repeat(value, _, _) => self.infer_expr_type(value).map(|ty| format!("[{ty}]")),
            Expr::Block(stmts, _) | Expr::Provide { body: stmts, .. } => match stmts.as_slice() {
                [Stmt::Expr(value)] => self.infer_expr_type(value),
                _ => stmts.last().and_then(|s| match s {
                    Stmt::Expr(value) => self.infer_expr_type(value),
                    _ => None,
                }),
            },
            Expr::Catch(inner,..) | Expr::TryQ(inner, _) => {
                let t = self.infer_expr_type(inner)?;
                if let Some(values) = t.strip_prefix("Result<").and_then(|s| s.strip_suffix('>')) {
                    return type_components(values).next().map(str::to_owned)
                }
                Some(
                    t.strip_prefix("Option<")
                        .and_then(|s| s.strip_suffix('>'))
                        .unwrap_or(&t)
                        .into(),
                )
            }
            Expr::If {
                then_body,
                else_body,
                ..
            } => {
                let ty = match then_body.last() {
                    Some(Stmt::Expr(expr)) => self.infer_expr_type(expr),
                    _ => None,
                };
                if ty.is_some() && ty.as_deref() != Some("str") {
                    return ty;
                }
                let other = else_body.as_deref().and_then(|arm| match arm {
                    Expr::Block(stmts, _) => match stmts.last()? {
                        Stmt::Expr(value) => self.infer_expr_type(value),
                        _ => None,
                    },
                    other => self.infer_expr_type(other),
                });
                if matches!(other.as_deref(), Some("String" | "_BloodText")) {
                    other
                } else {
                    ty.or(other)
                }
            }
            Expr::Char(_, _) => Some("u8".to_owned()),
            Expr::Field(base, field, _) => {
                if let Some((owner, _)) = self.qualified_variant(expr) {
                    return Some(owner);
                }
                if let Some(path) = intrinsics::path(expr) {
                    if let Some((ty, field)) = path
                        .strip_prefix("std.")
                        .and_then(|path| path.split_once('.'))
                    {
                        if (is_float_type_name(ty)
                            || (is_int_type_name(ty) && matches!(field, "MAX" | "MIN")))
                            && blood_std_const(ty, field).is_some()
                            && field != "SIGN"
                        {
                            return Some(ty.into());
                        }
                    }
                    let id=safe_ident(path.strip_prefix(&format!("{}.",self.namespace.join("."))).unwrap_or(&path));
                    if self.enum_tables.contains(&id) {return self.lookup_type(&id)}
                }
                if let Some(bt) = self.infer_expr_type(base) {
                    if field == "len"
                        && (bt.starts_with("Vec<")
                            || bt.starts_with('[')
                            || matches!(bt.as_str(), "str" | "String" | "_BloodText"))
                    {
                        return Some("u64".into());
                    }
                    if let Ok(index) = field.parse::<usize>() {
                        if let Some(types) = bt.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                            return types.split(',').nth(index).map(|s| s.trim().to_owned());
                        }
                    }
                    if bt=="_BloodWide" && matches!(field.as_str(),"hi"|"lo") {return Some("u64".into());}
                    let clean = bt.strip_suffix("SoA").unwrap_or(&bt);
                    if let Some(ft) = self.field_type(clean, field) {
                        return if bt.ends_with("SoA") {
                            Some(format!("Vec<{ft}>"))
                        } else {
                            Some(ft)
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
                if matches!(
                    idx.as_ref(),
                    Expr::Binary(".." | "..=", ..) | Expr::OpenRange(..)
                ) {
                    return self.infer_expr_type(base).map(|t| {
                        if matches!(t.as_str(), "String" | "_BloodText") {
                            "str".into()
                        } else if let Some(elem) =
                            t.strip_prefix("Vec<").and_then(|v| v.strip_suffix('>'))
                        {
                            format!("[{elem}]")
                        } else {
                            t
                        }
                    });
                }
                let bt = self.infer_expr_type(base)?;
                bt.strip_prefix("Vec<")
                    .and_then(|s| s.strip_suffix('>'))
                    .or_else(|| bt.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
                    .map(|s| s.split(';').next().unwrap_or(s).to_owned())
            }
            Expr::Call { callee, type_args, args, .. } => {
                match intrinsics::path(callee).as_deref() {
                    Some("std.BinaryHeap.from_vec") => return self.heap_element(args).map(|elem|format!("_BloodHeap_{elem}")),
                    Some("std.tasks.par_map") => return Some(format!("Vec<{}>",self.owned_type(type_args.get(1)?))),
                    Some("std.hot.try_box_new_shared") => return Some(format!("Result<u64, {}>",self.fmt_type(type_args.first()?))),
                    Some("std.hot.try_box_take" | "std.hot.try_box_put" | "std.hot.try_box_into_inner") =>
                        return Some(format!("Option<{}>",self.fmt_type(type_args.first()?))),
                    Some("std.hot.try_box_drop") => return Some("bool".into()),
                    Some("std.json.encode") => return Some("String".into()),
                    Some("std.json.get_str") => return Some("Result<String, _BloodJsonBad>".into()),
                    Some("std.json.decode") => return Some(format!("Result<{}, _BloodJsonBad>",self.fmt_type(type_args.first()?))),
                    _ => {}
                }
                if let Some((owner,_)) = self.qualified_variant(callee) { return Some(owner); }
                if let Some(ty) = self.borrowed_scalar(callee) { return Some(ty); }
                if let Some(ty) = self.buffer_type(callee, type_args, args, None) { return Some(ty); }
                if let Some(ty) = self.builtin_type(callee) { return Some(ty); }
                if let Expr::Field(base, meth, _) = callee.as_ref() {
                    if let Some(full) = intrinsics::path(callee) {
                        let ns = self.namespace.join(".");
                        if !ns.is_empty() {
                            if let Some(rest) = full.strip_prefix(&format!("{ns}.")) {
                                if let Some(ty) = self.call_result("", rest, type_args) {
                                    return Some(ty);
                                }
                            }
                        }
                    }
                    let owner = match base.as_ref() {
                        Expr::Field(..) if intrinsics::path(base).is_some_and(|path| self.nested.contains(&path)) => intrinsics::path(base),
                        Expr::Field(ns, name,_) if intrinsics::path(ns).as_deref()==Some(&self.namespace.join(".")) => Some(safe_ident(name)),
                        Expr::Ident(name, _) if self.lookup_type(&safe_ident(name)).is_none() => Some(name.clone()),
                        _ => self.infer_expr_type(base),
                    };
                    if matches!(meth.as_str(), "get" | "get_view") {
                        if let Some(rest) = owner.as_deref().and_then(|o| o.strip_prefix("_BloodBTreeMap_")) {
                            let val = rest
                                .strip_prefix("String_")
                                .or_else(|| rest.strip_prefix("Vec_u8_"))
                                .or_else(|| rest.split_once('_').map(|(_, v)| v))
                                .unwrap_or("");
                            if !val.is_empty() {
                                return Some(format!("Option<{val}>"));
                            }
                        }
                    }
                    if meth=="cmp" && owner.as_deref().is_some_and(is_int_type_name) { return Some("Ordering".into()); }
                    if owner.as_deref() == Some("BigInt") {
                        return Some(match meth.as_str() {
                            "to_str" | "to_str_radix" => "String",
                            "to_i64_checked" | "to_i64_wrapping" => "i64",
                            "to_u64_checked" | "to_u64_wrapping" | "bit_len" => "u64",
                            "trailing_zeros" => "Option<u64>",
                            "to_f64" => "f64",
                            "cmp" => "Ordering",
                            "div_rem" => "(BigInt, BigInt)",
                            "is_zero"|"is_pos"|"is_neg"|"is_one"|"is_power_of_two"|"eq" => "bool",
                            _=> "BigInt",
                        }.into());
                    }
                    if let Some(ty) = owner.as_deref() {
                        if let Some(ret) = self.call_result(ty, meth, type_args) {
                            return Some(ret);
                        }
                    }
                    match meth.as_str() {
                        "min" | "max" | "clamp" if type_args.len() == 1 => return Some(self.fmt_type(&type_args[0])),
                        "min" | "max" | "clamp" => return args.iter().find_map(|(_, _, e)| self.infer_expr_type(e)) ,
                        "len" => {
                            return Some(if self.in_usize_ctx {
                                "usize".to_owned()
                            } else {
                                "u64".to_owned()
                            });
                        }
                        "clone" if args.is_empty() && owner.as_deref()==Some("str") => {
                            return Some(if self.compact_text { "_BloodText" } else { "String" }.into());
                        }
                        "clone" if args.is_empty() => return owner,
                        "try_pop" if args.is_empty()=>return owner?.strip_prefix("Vec<")?.strip_suffix('>').map(|t|format!("Option<{t}>")),
                        "unwrap" if args.is_empty() => {
                            let ty=owner?;
                            if let Some(payload)=ty.strip_prefix("Option<").and_then(|t|t.strip_suffix('>')) {return Some(payload.into());}
                            if let Some(pair)=ty.strip_prefix("Result<").and_then(|t|t.strip_suffix('>')) {return type_components(pair).next().map(str::to_owned);}
                            return Some(ty);
                        }
                        "replace" if matches!(owner.as_deref(),Some("String" | "_BloodText" | "str"))=>return Some("String".into()),
                        "to_vec" if args.is_empty() => return owner?.strip_prefix('[')?.strip_suffix(']').map(|t|format!("Vec<{t}>")),
                        "rotate_left" | "rotate_right" | "wrapping_mul" | "wrapping_add" | "wrapping_sub" if args.len() == 1 && owner.as_deref().is_some_and(is_int_type_name) => return owner,
                        "to_u8" => return Some("u8".to_owned()),
                        "to_u16" => return Some("u16".to_owned()),
                        "to_u64" => return Some("u64".to_owned()),
                        "to_i64" => return Some("i64".to_owned()),
                        "to_u32" => return Some("u32".to_owned()),
                        "to_i32" | "trunc_i32" => return Some("i32".to_owned()),
                        "to_usize" => return Some("usize".to_owned()),
                        "to_f32" => return Some("f32".to_owned()),
                        "to_f64" => return Some("f64".to_owned()),
                        "abs" if args.is_empty() && owner.as_deref().is_some_and(|t| is_float_type_name(t) || is_int_type_name(t)) => return owner,
                        "to_bits" => return Some(if owner.as_deref() == Some("f64") { "u64" } else { "u32" }.into()),
                        "next_word" => return Some("(u64, u64)".to_owned()),
                        "byte" => return Some("u8".to_owned()),
                        "find_byte_in" => return Some("u64".to_owned()),
                        "trim_view" => return Some("str".to_owned()),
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
                    return self.call_result("", name, type_args);
                }
                None
            }
            Expr::Unary("try", inner, _) => {
                let inner = match inner.as_ref() {
                    Expr::Block(body, _) => match body.as_slice() {
                        [Stmt::Expr(Expr::TryQ(call, _))] => call,
                        _ => inner,
                    },
                    _ => inner,
                };
                let ty = self.infer_expr_type(inner)?;
                if let Expr::Call { callee, .. } = inner.as_ref() {
                    let target = match callee.as_ref() {
                        Expr::Field(base, name, _) => self
                            .infer_expr_type(base)
                            .map(|owner| format!("{owner}.{name}"))
                            .or_else(|| intrinsics::path(callee)),
                        other => intrinsics::path(other),
                    };
                    if let Some(error) = target.and_then(|key| self.failures.get(&safe_ident(&key)))
                    {
                        return Some(format!("Result<{ty}, {error}>"));
                    }
                }
                Some(ty)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let mut types = arms.iter().filter_map(|arm| {
                    if let Expr::Ident(id, _) = &arm.body {
                        let mut scope = BTreeMap::new();
                        bind_match_pat_type(
                            &arm.pat,
                            self.infer_expr_type(scrutinee).as_deref(),
                            &mut scope,
                        );
                        if let Some(ty) = scope.remove(&safe_ident(id)) {
                            return Some(ty);
                        }
                    }
                    self.infer_expr_type(&arm.body)
                });
                let mut chosen = types.next()?;
                for ty in types {
                    if ty == chosen {
                        continue;
                    }
                    match (chosen.as_str(), ty.as_str()) {
                        ("str", "_BloodText" | "String") => chosen = ty,
                        ("_BloodText" | "String", "str") => (),
                        _ => return None,
                    }
                }
                Some(chosen)
            }
            Expr::Unary("!", _, _) => Some("bool".to_owned()),
            Expr::Unary("-" | "~", inner, _) | Expr::Paren(inner, _) => self.infer_expr_type(inner),
            Expr::Binary(op, lhs, rhs, _) => {
                if let Some(t) = self.lane_result(op, lhs, rhs) { return Some(t); }
                if matches!(*op, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else {
                    let left=self.infer_expr_type(lhs);
                    if left.as_deref()==Some("f32") && self.infer_expr_type(rhs).as_deref()==Some("f64"){
                        return Some("f64".into())
                    }
                    left.or_else(|| self.infer_expr_type(rhs))
                }
            }
            _ => None,
        }
    }

    fn bind_record_fields(
        &self,
        pat: &Pattern,
        expected: Option<&str>,
        scope: &mut BTreeMap<String, String>,
    ) {
        if let Pattern::Variant { prefix, name, args } = pat {
            let id = safe_ident(name);
            let owner = prefix.as_deref().or(expected).or_else(|| {
                let found = self.variants.get(&id)?;
                found
                    .first()
                    .filter(|_| found.len() == 1)
                    .map(String::as_str)
            });
            if let ("Some" | "Err" | "Ok", [sub]) = (name.as_str(), args.as_slice()) {
                self.bind_record_fields(sub, variant_input(name, expected), scope);
            }
            if let Some((owner, fields)) = self.positional_record(name, owner, args.len()) {
                for (p, field) in args.iter().zip(fields) {
                    let ty = self.field_type(&format!("{owner}.{name}"), &field);
                    bind_match_pat_type(p, ty.as_deref(), scope);
                    self.bind_record_fields(p, ty.as_deref(), scope);
                }
            }
            if let Some(types)=owner.and_then(|t|self.tuple_payloads.get(&(t.trim_start_matches("view ").to_owned(),id))) {
                for (p,ty) in args.iter().zip(types){
                    bind_match_pat_type(p,Some(ty),scope);
                    self.bind_record_fields(p,Some(ty),scope);
                }
            }
        }
        if let Pattern::Record { path,fields,.. }=pat {
            let Some(owner)=self.record_name(path,expected) else {return};
            for (name, sub) in fields {
                let ty = self.struct_fields.get(&(owner.clone(),safe_ident(name)));
                bind_match_pat_type(sub, ty.map(String::as_str), scope);
                self.bind_record_fields(sub,ty.map(String::as_str),scope);
            }
        }
    }

    // Blood permits positional construction and matching in declaration
    // order even when the enum payload is a named record.
    fn qualified_variant(&self, expr: &Expr) -> Option<(String, String)> {
        let Expr::Field(owner, tag, _) = expr else {
            return None;
        };
        let Expr::Ident(name, _) = owner.as_ref() else {
            return None;
        };
        let ty = safe_ident(name);
        if self.lookup_type(&ty).is_some() {
            return None;
        }
        let id = safe_ident(tag);
        (self.variants.get(&id)?.contains(&ty)).then_some((ty, id))
    }

    fn positional_record(
        &self,
        name: &str,
        expected: Option<&str>,
        count: usize,
    ) -> Option<(String, Vec<String>)> {
        let id = safe_ident(name);
        let owners = self.variants.get(&id)?;
        let owner = expected
            .and_then(|ty| owners.get(ty))
            .or_else(|| owners.first().filter(|_| owners.len() == 1))?;
        let fields = &self
            .aggregates
            .get(owner)?
            .variants
            .iter()
            .find(|v| safe_ident(&v.name) == id)?
            .struct_fields;
        if fields.is_empty() || fields.len() != count {
            return None;
        }
        Some((
            owner.clone(),
            fields.iter().map(|f| safe_ident(&f.name)).collect(),
        ))
    }

    fn render_pattern(&self, pat: &Pattern) -> String {
        self.pattern_at(pat,None)
    }

    fn pattern_at(&self, pat:&Pattern, expected:Option<&str>) -> String {
        match pat {
            Pattern::Assert(p) => self.render_pattern(p),
            Pattern::Wild => "_".to_owned(),
            Pattern::Ident(s) if matches!(s.as_str(), "true" | "false") => s.to_owned(),
            Pattern::Ident(s) => safe_ident(s),
            Pattern::Tuple(elems) => {
                if elems.is_empty()
                    && expected.is_some_and(|t| t.trim_start_matches("view ") == "_BloodUnit")
                {
                    return "_BloodUnit {}".into();
                }
                let parts: Vec<String> = elems.iter().map(|e| self.render_pattern(e)).collect();
                format!("({})", parts.join(", "))
            }
            Pattern::Variant { prefix, name, args } => {
                let id = safe_ident(name);
                let resolved_owner = prefix
                    .as_deref()
                    .map(safe_ident)
                    .or_else(|| {
                        let exp = expected?;
                        let exp_base = exp.split('<').next().unwrap_or(exp);
                        self.variants
                            .get(&id)
                            .is_some_and(|owners| owners.contains(exp_base))
                            .then(|| exp_base.to_owned())
                    });
                let head = match prefix {
                    Some(p) if p == "std.json.Token" => format!("_BloodJsonToken.{id}"),
                    Some(p) if p == "std.json.Kind" => format!("_BloodJsonKind.{id}"),
                    Some(p) if p == "std.json.Surrogate" => format!("_BloodJsonSurrogate.{id}"),
                    Some(p) if p == "std.json.Value" => format!("_BloodJsonValue.{id}"),
                    Some(p) => format!("{p}.{id}"),
                    None => match resolved_owner.as_deref() {
                        Some(owner) => format!("{owner}.{id}"),
                        None => format!(".{id}"),
                    },
                };
                if args.is_empty() {
                    if matches!(id.as_str(), "Some" | "Ok" | "Err") && !self.variants.contains_key(&id) {
                        return format!("{head}(_)");
                    }
                    let parent = resolved_owner.or_else(|| {
                        if expected.is_some() {
                            return None;
                        }
                        let owners = self.variants.get(&id)?;
                        (owners.len() == 1).then(|| owners.first().cloned()).flatten()
                    });
                    if parent.is_some_and(|owner| {
                        let variant = format!("{owner}.{id}");
                        self.struct_fields.keys().any(|(class, _)| *class == variant)
                    }) { return format!("{head} {{ .. }}"); }
                    head
                } else {
                    if let Some((owner, fields)) =
                        self.positional_record(name, prefix.as_deref().or(expected), args.len())
                    {
                        let parts = fields
                            .into_iter()
                            .zip(args)
                            .map(|(field, pat)| format!("{field}: {}", self.render_pattern(pat)))
                            .collect::<Vec<_>>();
                        return format!("{owner}.{id} {{ {} }}", parts.join(", "));
                    }
                    let parts: Vec<String> = args
                        .iter()
                        .enumerate()
                        .map(|(idx, e)| {
                            let payload_ty = variant_input(name, expected).or_else(|| {
                                let owner = resolved_owner.as_deref()?;
                                self.tuple_payloads
                                    .get(&(owner.to_owned(), id.clone()))?
                                    .get(idx)
                                    .map(String::as_str)
                            });
                            self.pattern_at(e, payload_ty)
                        })
                        .collect();
                    format!("{head}({})", parts.join(", "))
                }
            }
            Pattern::Record { path, fields, rest } => {
                if *rest && fields.is_empty() && path.len()==2 && path[0].is_empty()
                    && matches!(path[1].as_str(),"Some"|"Ok"|"Err") && !self.variants.contains_key(&path[1]) {
                    return format!(".{}(_)",path[1]);
                }
                let head = self.record_pattern_head(path);
                let mut parts = fields.iter().map(|(name, pat)| {
                    let field = safe_ident(name);
                    let binding = self.render_pattern(pat);
                    if binding == field { field } else { format!("{field}: {binding}") }
                }).collect::<Vec<_>>();
                if *rest { parts.push("..".into()); }
                format!("{head} {{ {} }}", parts.join(", "))
            }
            Pattern::Lit(e) => match e {
                Expr::Int(s, _) => s.clone(),
                Expr::Unary("-", inner, _) => match inner.as_ref() {
                    Expr::Int(s, _) => format!("-{s}"),
                    Expr::Float(s, _) => format!("-{s}"),
                    _ => "_".to_owned(),
                },
                Expr::Char(s, _) => char_to_u8_literal(s),
                Expr::Str(s, _) => escape_slime_string(s),
                _ => "_".to_owned(),
            },
        }
    }

    fn record_pattern_head(&self, path: &[String]) -> String {
        let path = path.strip_prefix(self.namespace).unwrap_or(path);
        let path = if matches!(path,[ns, name] if ns == "std" && matches!(name.as_str(), "Overflow" | "Malformed" | "DivByZero" | "NotFound")) {
            &path[1..]
        } else {
            path
        };
        match path {
            [a, b, c] if a == "std" && b == "json" && c == "Bad" => "_BloodJsonBad".into(),
            [a, b, c, d] if a == "std" && b == "json" && c == "Value" => format!("_BloodJsonValue.{d}"),
            [a, b, c] if a == "std" && b == "sys" && c == "IoError" => "_BloodIoError".into(),
            [a, b, c] if a == "std" && b == "time" && c == "Timestamp" => "_BloodTimestamp".into(),
            [a, b, c, d] if a == "std" && b == "log" && c == "Level" => format!("_BloodLogLevel.{d}"),
            [a, b, c, d] if a == "std" && b == "log" && c == "SpanStatus" => format!("_BloodSpanStatus.{d}"),
            [a, b, c, d] if a == "std" && b == "log" && c == "Value" => format!("_BloodLogValue.{d}"),
            [a, b, c, d] if a == "std" && b == "log" && c == "Field" => format!("_BloodLogField.{d}"),
            [a, b, c, d, e] if a == "std" && b == "log" && c == "Record" && d == "Kind" => format!("_BloodLogRecordKind.{e}"),
            [a, b, c, d] if a == "std" && b == "sys" && c == "IoKind" => format!("_BloodIoKind.{d}"),
            [a, b, c, d] if a == "std" && b == "sys" && c == "FileKind" => format!("_BloodFileKind.{d}"),
            [a, b, c, d] if a == "std" && b == "sys" && c == "OpenHow" => format!("_BloodOpenHow.{d}"),
            [a, b, c, d] if a == "std" && b == "enc" && c == "Case" => format!("_BloodCase.{d}"),
            [a, b, c] if a == "std" && b == "Ordering" => format!("Ordering.{c}"),
            [a, b, c] if a == "crypto" && b == "Error" => format!("_BloodCryptoError.{c}"),
            _ => path
                .iter()
                .map(|p| if p.is_empty() { String::new() } else { safe_ident(p) })
                .collect::<Vec<_>>()
                .join("."),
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
        let joined = path.strip_prefix(self.namespace).unwrap_or(&path).join(".");
        if self.nested.contains(&joined) {
            return Some(safe_ident(&joined));
        }
        if joined.contains('.')
            && self.own.contains(&joined)
            && self.enum_tables.contains(&safe_ident(&joined))
        {
            return Some(format!("{}()", safe_ident(&joined)));
        }
        if matches!(joined.as_str(),"std.hash.FNV_BASIS" | "std.hash.FNV_PRIME") {
            return Some(if joined.ends_with("BASIS") {"14695981039346656037u64"} else {"1099511628211u64"}.into());
        }
        if joined == "std.os.EIO" {
            return Some("_BLOOD_OS_EIO".into());
        }
        if joined == "std.os.EBADF" {
            return Some("_BLOOD_OS_EBADF".into());
        }
        if joined == "std.os.ENOSYS" {
            return Some("_BLOOD_OS_ENOSYS".into());
        }
        if let Some(rest) = joined.strip_prefix("std.Ordering.") {
            if matches!(rest, "Less" | "Equal" | "Greater") {
                self.declare("ordering", "@copy\npub enum Ordering { Less, Equal, Greater }");
                return Some(format!("Ordering.{rest}"));
            }
        }
        if let Some(rest) = joined.strip_prefix("crypto.Error.") {
            if !rest.contains('.') {
                self.declare_crypto_support();
                return Some(format!("_BloodCryptoError.{}", safe_ident(rest)));
            }
        }
        if let Some(rest) = joined.strip_prefix("std.enc.Case.") {
            if matches!(rest, "Lower" | "Upper") {
                self.declare_log_support();
                return Some(format!("_BloodCase.{rest}"));
            }
        }
        for (prefix, mapped) in [
            ("std.log.Level.", "_BloodLogLevel."),
            ("std.log.Record.Kind.", "_BloodLogRecordKind."),
            ("std.log.SpanStatus.", "_BloodSpanStatus."),
            ("std.log.Value.", "_BloodLogValue."),
            ("std.log.Field.", "_BloodLogField."),
            ("std.sys.IoKind.", "_BloodIoKind."),
            ("std.sys.FileKind.", "_BloodFileKind."),
            ("std.sys.OpenHow.", "_BloodOpenHow."),
        ] {
            if let Some(rest) = joined.strip_prefix(prefix) {
                if !rest.contains('.') {
                    self.declare_log_support();
                    return Some(format!("{mapped}{}", safe_ident(rest)));
                }
            }
        }
        if let Some([name]) = path.strip_prefix(self.namespace) {
            if self.own.contains(name)
                || self.defaults.contains_key(name)
                || self.variants.values().any(|owners| owners.contains(name))
            {
                return Some(safe_ident(name));
            }
        }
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

    fn record_update(&mut self, ty: &str, fields: &[(String, Expr)], base: &Expr, line: usize) -> String {
        // Evaluate replacements before the base. A mutating call in either
        // position must not see a value from a later expression.
        let mut prefix = format!("_blood_update_{line}");
        while self.local_types.iter().any(|scope| scope.keys().any(|n| n.starts_with(&prefix))) {
            prefix.push('_');
        }
        let mut stmts = Vec::new();
        for (idx, (name, expr)) in fields.iter().enumerate() {
            let field = self.struct_fields.get(&(ty.to_owned(), safe_ident(name))).cloned();
            let value = self.render_expr(expr, field.as_deref());
            let annotation = field.map(|t| format!(": {t}")).unwrap_or_default();
            stmts.push(format!("let {prefix}_{idx}{annotation} = {value}"));
        }
        let value = self.render_expr(base, Some(ty));
        stmts.push(format!("let mut {prefix}: {ty} = {value}"));
        for (idx, (name, _)) in fields.iter().enumerate() {
            stmts.push(format!("{prefix}.{} = {prefix}_{idx}", safe_ident(name)));
        }
        stmts.push(prefix);
        format!("{{ {} }}", stmts.join("\n"))
    }

    fn render_expr(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        if let Some(ty)=expected_ty {
            if matches!(expr, Expr::Call{callee,args,..} if args.is_empty() && intrinsics::path(callee).as_deref()==Some("std.Default.default")) {
                return format!("{ty}.default()");
            }
            if matches!(expr, Expr::Call{callee,args,..} if args.is_empty() && intrinsics::path(callee).as_deref()==Some("std.crypto.Wipe.wipe_blank")) {
                return format!("{ty}.wipe_blank()");
            }
        }
        if let Some(name)=expected_ty.filter(|s|s.starts_with("_BloodRecordMap_")) {
            if matches!(expr, Expr::Call {callee,args,..} if args.is_empty() && intrinsics::path(callee).as_deref()==Some("Map.new")) {
                return format!("{name}.new()");
            }
        }
        if expected_ty == Some("String") && self.infer_expr_type(expr).as_deref()==Some("_BloodText") {
            return format!("String.from({}.as_str())", self.render_expr(expr,None));
        }
        if expected_ty == Some("String") && !matches!(expr,Expr::Str(..)) && self.infer_expr_type(expr).as_deref()==Some("str") {
            return format!("String.from({})",self.render_expr(expr,None));
        }
        if expected_ty==Some("Option<_BloodText>") && self.infer_expr_type(expr).as_deref()==Some("Option<str>") {
            let s = self.render_expr(expr, None);
            return format!("(match {s} {{ Some(_opt_s) => Some(_BloodText.from_str(_opt_s)), None => None }})");
        }
        if expected_ty==Some("_BloodOptionalText") {
            let inferred = self.infer_expr_type(expr);
            if matches!(inferred.as_deref(), Some("Option<str>")) {
                let s = self.render_expr(expr, None);
                return format!("(match {s} {{ Some(_opt_s) => _BloodOptionalText.some(take _BloodText.from_str(_opt_s)), None => _BloodOptionalText.none() }})");
            }
            if matches!(inferred.as_deref(), Some("Option<_BloodText>")) {
                let s = self.render_expr(expr, None);
                return format!("(match {s} {{ Some(_opt_s) => _BloodOptionalText.some(take _opt_s), None => _BloodOptionalText.none() }})");
            }
        }
        if expected_ty==Some("_BloodText") && !matches!(expr,Expr::Str(..)) && self.infer_expr_type(expr).as_deref()==Some("str") {
            if let Expr::Ident(name, _) = expr {
                if let Some(val) = self.const_strs.get(&safe_ident(name)).cloned() {
                    return self.blood_text_lit(&val);
                }
            }
            return format!("_BloodText.from_str({})",self.render_expr(expr,None));
        }
        if expected_ty==Some("_BloodText") && self.infer_expr_type(expr).as_deref()==Some("String") {
            return format!("_BloodText.from_str({}.as_str())",self.render_expr(expr,None));
        }
        if expected_ty == Some("str") && matches!(self.infer_expr_type(expr).as_deref(),Some("String" | "_BloodText")) {
            return format!("{}.as_str()", self.render_expr(expr, None));
        }
        if expected_ty == Some("[u8]") && matches!(self.infer_expr_type(expr).as_deref(),Some("str" | "String" | "_BloodText")) {
            return format!("{}.as_bytes()", self.render_expr(expr, Some("str")));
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
            Expr::Format(items,tail,_) => self.render_interpolation(items,tail),
            Expr::Str(s, _) => {
                if expected_ty == Some("_BloodText") {
                    return self.blood_text_lit(s);
                }
                let value = escape_slime_string(s);
                if s.is_empty() && expected_ty == Some("String") {
                    return "String.with_capacity(0usize)".into();
                }
                if expected_ty == Some("String") {
                    format!("String.from({value})")
                } else { value }
            }
            Expr::Char(c, _) => {
                let byte=char_to_u8_literal(c);
                if let Some(t)=expected_ty.filter(|t|is_int_type_name(t) && *t!="u8") {
                    return format!("{}{t}",byte.trim_end_matches("u8"))
                }
                byte
            }
            Expr::Ident(name, _) => {
                let sn = safe_ident(name);
                if self.enum_tables.contains(&sn) && !self.local_types.iter().skip(1).any(|scope| scope.contains_key(&sn)) {
                    return format!("{sn}()");
                }
                if let Some(target) = self.view_aliases.get(&sn) {
                    target.value()
                } else {
                    sn
                }
            }
            Expr::DotVariant { name, args, .. } => {
                if expected_ty == Some("Option<_BloodText>") && name=="Some" {
                    if let Some([v])=args.as_deref() {
                        return format!(".Some({})",self.render_expr(v,Some("_BloodText")));
                    }
                }
                if expected_ty == Some("Option<String>") && name=="Some" {
                    if let Some([v])=args.as_deref() {
                        return format!(".Some({})",self.render_expr(v,Some("String")));
                    }
                }
                if expected_ty == Some("_BloodOptionalText") {
                    if let Some(values)=args {
                        if let [v]=values.as_slice() {
                            return format!("_BloodOptionalText.some(take {})",self.render_expr(v,Some("_BloodText")));
                        }
                    } else if name=="None" { return "_BloodOptionalText.none()".into(); }
                }
                let head = if name == "Some"
                    && !self.variants.contains_key(name)
                    && expected_ty
                        .or(self.cur_ret_ty.as_deref())
                        .is_some_and(|s| s.starts_with("Option<view "))
                {
                    "Some".into()
                } else if matches!(name.as_str(), "Less" | "Equal" | "Greater")
                    && !self.variants.contains_key(name)
                {
                    self.declare(
                        "ordering",
                        "@copy\npub enum Ordering { Less, Equal, Greater }",
                    );
                    format!("Ordering.{name}")
                } else if let Some(owner) = expected_ty
                    .filter(|ty| self.variants.get(&safe_ident(name)).is_some_and(|set| set.contains(*ty)))
                {
                    format!("{owner}.{}", safe_ident(name))
                } else {format!(".{}", safe_ident(name))};
                match args {
                    Some(list) => {
                        if let Some((owner, fields)) =
                            self.positional_record(name, expected_ty, list.len())
                        {
                            let record = Expr::StructLit {
                                path: vec![owner, name.clone()],
                                fields: fields.into_iter().zip(list.iter().cloned()).collect(),
                                type_args: Vec::new(),
                                base: None,
                                line: expr.line(),
                            };
                            return self.render_expr(&record, expected_ty);
                        }
                        let id=safe_ident(name);
                        let payload=expected_ty.and_then(|owner|self.tuple_payloads.get(&(owner.to_owned(),id.clone())))
                            .or_else(||{
                                let owners=self.variants.get(&id)?;
                                if owners.len()!=1{return None;}
                                self.tuple_payloads.get(&(owners.first()?.clone(),id.clone()))
                            }).cloned().unwrap_or_default();
                        let mut out = Vec::with_capacity(list.len());
                        for (index, a) in list.iter().enumerate() {
                            let expected = if matches!(name.as_str(), "Some" | "Ok" | "Err") {
                                variant_input(name, expected_ty)
                            } else {
                                payload.get(index).map(String::as_str)
                            };
                            out.push(self.render_expr(a, expected));
                        }
                        format!("{head}({})", out.join(", "))
                    }
                    None => head,
                }
            }
            Expr::Tuple(elems, _) => {
                if elems.is_empty() && expected_ty == Some("_BloodUnit") {
                    return "_BloodUnit {}".into();
                }
                let expected_parts: Vec<&str> = expected_ty
                    .and_then(|t| t.strip_prefix('(')?.strip_suffix(')'))
                    .map(|inner| type_components(inner).collect())
                    .unwrap_or_default();
                let mut out = Vec::with_capacity(elems.len());
                for (idx, e) in elems.iter().enumerate() {
                    out.push(self.render_expr(e, expected_parts.get(idx).copied()));
                }
                format!("({})", out.join(", "))
            }
            Expr::Comprehension(value, name, input, _) => self.comprehension(value,name,input,expected_ty),
            Expr::Repeat(elem, count, _) => {
                let value = self.render_expr(elem, None);
                let size = self.render_expr(count, None);
                format!("[{value}; {size}]")
            }
            Expr::Array(elems, _) => {
                if elems.is_empty() && expected_ty.is_some_and(|ty|ty.starts_with("Set<")){return "Set.new()".into()}
                if let Some(ty) = expected_ty.filter(|t| t.starts_with("Vec<")) {
                    if !elems.is_empty() {
                        let elem = &ty[4..ty.len()-1];
                        let mut body = format!("let mut _blood_list: {ty} = Vec.with_capacity({}usize)",elems.len());
                        for e in elems { body.push_str(&format!("\n_blood_list.push({})",self.render_expr(e,Some(elem)))); }
                        return format!("{{ {body}\n_blood_list }}");
                    }
                }
                if elems.is_empty() && expected_ty.is_some_and(|t| t.starts_with("Vec<")) {
                    return "Vec.with_capacity(0usize)".into();
                }
                // Interpolation owns its buffer. Keep homogeneous string arrays owned
                // so no borrowed element can outlive a temporary.
                let arr_elem = expected_ty.and_then(|t| {
                    let inner = t.strip_prefix('[')?.strip_suffix(']')?;
                    let (elem, _) = inner.split_once(';')?;
                    Some(elem.trim())
                });
                let owned = elems.iter().any(|e| self.infer_expr_type(e).as_deref() == Some("String"));
                let mut out = Vec::with_capacity(elems.len());
                for e in elems {
                    let elem_ty = match arr_elem {
                        Some(et) if et.starts_with('(') && et.ends_with(')') => Some(et),
                        Some(et) => Some(et),
                        None => owned.then_some("String"),
                    };
                    out.push(self.render_expr(e, elem_ty));
                }
                format!("[{}]", out.join(", "))
            }
            Expr::StructLit {
                path,
                fields,
                type_args,
                base,
                line,
            } => {
                if path.len() == 1 && path[0] == "Vec" && fields.len() == 1 && fields[0].0 == "items" {
                    return self.render_expr(&fields[0].1, expected_ty);
                }
                self.standard_error(&path.join("."));
                let sname = match self.record_constructor(path, fields, expected_ty) {
                    Some(name) => name,
                    None => {
                        self.em.diag("M_BLOOD_RECORD", *line, "cannot infer variant owner");
                        path.join(".")
                    }
                };
                if let Some(base) = base {
                    return self.record_update(&sname, fields, base, *line);
                }
                let defaults = self.defaults.get(&sname).cloned().unwrap_or_default();
                let omitted = defaults.iter().filter(|(name, _)| !fields.iter().any(|(n, _)| n == name));
                // A shorthand owner can be read again in later fields.
                // Keep just those owners in place until construction, and
                // evaluate the other fields once, in declaration order.
                let delayed = fields
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (field, value))| {
                        let Expr::Ident(name, _) = value else {
                            return None;
                        };
                        let ty = self.infer_expr_type(value)?;
                        let owned = ty.starts_with("Vec<")
                            || ty == "String"
                            || ty.starts_with("Box<")
                            || (self.defaults.contains_key(&ty)
                                && !self.copy_records.contains(&ty));
                        (owned
                            && fields[index + 1..]
                                .iter()
                                .any(|(_, e)| buffers::reads_owner(e, name)))
                        .then_some(field.as_str())
                    })
                    .collect::<BTreeSet<_>>();
                let mut preparation = String::new();
                let mut out = Vec::with_capacity(fields.len());
                for (fname, val) in fields.iter().chain(omitted) {
                    if self.writeback.get(&sname).is_some_and(|p| p.omits(fname)) {
                        continue;
                    }
                    let field = (sname.clone(), fname.clone());
                    let is_default = !fields.iter().any(|(n, _)| n == fname);
                    if is_default && !self.expanding.insert(field.clone()) {
                        self.em.diag("M_BLOOD_DEFAULT", *line, "recursive field initializer");
                        continue;
                    }
                    let sfn = safe_ident(fname);
                    let owner = expected_ty
                        .map(str::to_owned)
                        .or_else(|| self.infer_expr_type(expr))
                        .unwrap_or_else(|| sname.clone());
                    let fty = self
                        .field_type(&owner, &sfn)
                        .or_else(|| self.field_type(&sname, &sfn));
                    let val_ty = self.infer_expr_type(val);
                    let mut vs = self.render_expr(val, fty.as_deref());
                    if fty.as_deref().is_some_and(|t| t.starts_with('[') && !t.contains(';')) {
                        if val_ty.as_deref().is_some_and(|t|t.starts_with("Vec<")) {
                            vs.push_str(".as_slice()");
                        } else if matches!(val, Expr::Array(values, _) if values.is_empty()) && fty.as_deref() == Some("[u8]") {
                            vs = "\"\".as_bytes()".into();
                        } else if !matches!(val_ty.as_deref(),Some("str" | "String")) {
                            vs.push_str("[..]");
                        }
                    }
                    if let (Some(ft), Some(vt)) = (fty.as_deref(), val_ty.as_deref()) {
                        if ft != vt && is_int_type_name(ft) && is_int_type_name(vt) {
                            vs = format!("{vs}.to_{ft}()");
                        }
                    }
                    if is_default { self.expanding.remove(&field); }
                    if !delayed.is_empty() && !delayed.contains(fname.as_str()) {
                        let mut tmp = format!("_blood_field_{line}_{}", out.len());
                        while self.lookup_type(&tmp).is_some() || self.own.contains(&tmp) {
                            tmp.push('_');
                        }
                        let annotation = fty.map_or_else(String::new, |ty| format!(": {ty}"));
                        preparation.push_str(&format!("let {tmp}{annotation} = {vs}\n"));
                        vs = tmp;
                    }
                    out.push(format!("{sfn}: {vs}"));
                }
                let mut value = format!("{sname} {{ {} }}", out.join(", "));
                if !preparation.is_empty() {
                    value = format!("{{ {preparation}{value} }}");
                }
                if type_args.is_empty() {
                    return value;
                }
                let args = type_args
                    .iter()
                    .map(|arg| self.type_argument(arg))
                    .collect::<Vec<_>>();
                format!(
                    "{{ let _blood_instance: {sname}<{}> = {value}\n_blood_instance }}",
                    args.join(", ")
                )
            }
            Expr::Field(base, field, _) => {
                if let Expr::Ident(owner, _) = base.as_ref() {
                    if let Some(loan) =
                        self.view_aliases
                            .get(&format!("{}.{}", safe_ident(owner), field))
                    {
                        return loan.value();
                    }
                }
                if field == "BitSet" && matches!(base.as_ref(),Expr::Ident(n,_) if n=="std") {
                    self.declare_type("_BloodBitSet");
                    return "_BloodBitSet".into();
                }
                if matches!(field.as_str(), "MAX_BITS" | "MAX_WORDS")
                    && intrinsics::path(base).as_deref() == Some("std.BitSet")
                {
                    return if field == "MAX_BITS" {
                        "1073741824u64"
                    } else {
                        "16777216u64"
                    }
                    .into();
                }
                if field == "None"
                    && matches!(&**base, Expr::Ident(name,_) if name=="Option")
                    && self.lookup_type("Option").is_none()
                {
                    return "None".into();
                }
                if let Some(owner) = intrinsics::path(base) {
                    if owner == "std.json.Token" {
                        self.declare_json();
                        return format!("_BloodJsonToken.{field}");
                    }
                    if owner == "std.json.Kind" {
                        self.declare_pull();
                        return format!("_BloodJsonKind.{field}");
                    }
                    if owner == "std.json.Surrogate" {
                        self.declare_pull();
                        return format!("_BloodJsonSurrogate.{field}");
                    }
                }
                if field == "HEX_VALUES" && matches!(&**base, Expr::Field(root, enc, _) if enc == "enc" && matches!(&**root, Expr::Ident(name, _) if name == "std")) {
                    let table = (0u8..=255).map(|byte| {
                        char::from(byte).to_digit(16).unwrap_or(255).to_string()
                    }).collect::<Vec<_>>().join(", ");
                    self.declare("hex", &format!("const _BLOOD_HEX: [u8; 256] = [{table}]"));
                    return "_BLOOD_HEX".into();
                }
                // Map Blood `std.u64.MAX` / `std.i64.MIN` constants directly to Slime literals.
                if let Expr::Field(std_id, tname, _) = base.as_ref() {
                    if matches!(std_id.as_ref(), Expr::Ident(s, _) if s == "std") {
                        if let Some(lit) = blood_std_const(tname, field) {
                            return lit.to_owned();
                        }
                    }
                }
                let bs = self.render_expr(base, None);
                if self.infer_expr_type(expr).as_deref() == Some("_BloodOptionalText")
                    && expected_ty == Some("Option<str>")
                {
                    return format!("{bs}.{}.view()",safe_ident(field));
                }
                if field == "len" && self.infer_expr_type(base).is_some_and(|t| t.starts_with("Vec<") || t.starts_with('[') || matches!(t.as_str(),"str"|"String"|"_BloodText")) {
                    return format!("{bs}.len().to_u64()");
                }
                if field.bytes().all(|b| b.is_ascii_digit()) { return format!("{bs}.{field}"); }
                format!("{bs}.{}", safe_ident(field))
            }
            Expr::OpenRange(lo, hi, _) => {
                let l = lo.as_deref().map(|e| self.render_as_usize(e)).unwrap_or_default();
                let h = hi.as_deref().map(|e| self.render_as_usize(e)).unwrap_or_default();
                format!("{l}..{h}")
            }
            Expr::Index(base, idx, _) => {
                if !matches!(idx.as_ref(), Expr::Binary(".." | "..=", ..) | Expr::OpenRange(..)) {
                    if let Some(place) = self.loan_element(base, idx) { return place; }
                }
                let mut bs = self.render_expr(base, None);
                if matches!(idx.as_ref(), Expr::Binary(".." | "..=", ..) | Expr::OpenRange(..)) {
                    match self.infer_expr_type(base).as_deref() {
                        Some("_BloodText") => bs.push_str(".as_str()"),
                        Some(ty) if ty.starts_with("Vec<") => bs.push_str(".as_slice()"),
                        _ => {}
                    }
                }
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
            } => {
                if intrinsics::path(callee).as_deref() == Some("Option.Some")
                    && args.len() == 1
                    && self.lookup_type("Option").is_none()
                {
                    let payload = expected_ty.and_then(|ty| variant_input("Some", Some(ty)));
                    return format!("Some({})", self.render_expr(&args[0].2, payload));
                }
                if let Some((owner, id)) = self.qualified_variant(callee) {
                    if let Some((_, fields)) = self.positional_record(&id, Some(&owner), args.len())
                    {
                        let record = Expr::StructLit {
                            path: vec![owner, id],
                            fields: fields
                                .into_iter()
                                .zip(args.iter().map(|a| a.2.clone()))
                                .collect(),
                            type_args: type_args.clone(),
                            base: None,
                            line: *line,
                        };
                        return self.render_expr(&record, expected_ty);
                    }
                }
                let value = self
                    .buffer_call(callee, type_args, args, expected_ty)
                    .or_else(|| self.btree_call(callee, type_args, expected_ty))
                    .or_else(|| self.btree_method_call(callee, args))
                    .or_else(|| self.json_call_with_expected(callee, type_args, args, expected_ty))
                    .unwrap_or_else(|| self.render_call(callee, type_args, args, *line));
                if self.forwarding_failure(callee) {
                    format!("{value}?")
                } else if self.borrowed_scalar(callee).is_some()
                    && !expected_ty.is_some_and(|ty| ty.starts_with("view "))
                {
                    format!("{value}.copied()")
                } else {
                    self.read_optional(expr, value, expected_ty)
                }
            }
            Expr::Unary(op, inner, line) => match *op {
                "try" => {
                    if let Expr::Block(body,_)=inner.as_ref() {
                        // A single question-mark call already returns the desired
                        // Result. In particular there is no test-level unwrap.
                        if let [Stmt::Expr(Expr::TryQ(call,_))]=body.as_slice(){
                            return self.fallible_expr(call)
                        }
                        if let Some(error)=self.current_failure.clone(){
                            return self.attempt(body,&error,expected_ty);
                        }
                    }
                    self.render_expr(inner,None)
                },
                "spawn" => {
                    self.em.diag(
                        "M_BLOOD_SPAWN",
                        *line,
                        "Blood `spawn` requires explicit Slime `tasks { spawn { ... } }` scope",
                    );
                    format!("spawn {{ {} }}", self.render_expr(inner, None))
                }
                "-" => self
                    .unary_lanes(inner, "-")
                    .unwrap_or_else(|| format!("-{}", self.render_atom_if_bin(inner))),
                "!" => format!("!{}", self.render_atom_if_bin(inner)),
                "~" => self
                    .unary_lanes(inner, "~")
                    .unwrap_or_else(|| format!("~{}", self.render_atom_if_bin(inner))),
                _ => self.render_expr(inner, None),
            },
            Expr::Binary(op, lhs, rhs, _) => self.render_binary(op, lhs, rhs, expected_ty),
            Expr::Rethrow(_) => unreachable!("only parsed at the top level of catch arms"),
            Expr::CheckedError(inner, _) => {
                self.declare("expect_err", "fn _blood_expect_err<T,E>(take value: Result<T,E>) -> E {
    let err: Option<E> = match value { Err(failure) => Some(failure), Ok(_) => None }
    err.unwrap()
}");
                format!("_blood_expect_err(take {})", self.render_expr(inner,None))
            }
            Expr::TryQ(inner, _) if self.in_test_body => format!("{}.unwrap()", self.fallible_expr(inner)),
            Expr::TryQ(inner, _) => {
                if let Some(call) = self.inline_visitor(inner) {
                    return format!("{call}?");
                }
                if let Some((outer, errors)) = self.error_union.clone() {
                    if errors
                        .iter()
                        .any(|e| e.len() == 1 && e.as_bytes()[0].is_ascii_uppercase())
                    {
                        let rendered = self.fallible_expr(inner);
                        let err_ty = self
                            .call_errors(inner)
                            .and_then(|mut v| v.pop())
                            .or_else(|| {
                                if let Expr::Call { callee, .. } = inner.as_ref() {
                                    if let Expr::Ident(n, _) = callee.as_ref() {
                                        let ret = self.lookup_type(&safe_ident(n))?;
                                        if ret.contains("Result<") {
                                            return errors
                                                .iter()
                                                .find(|e| e.len() == 1 && e.as_bytes()[0].is_ascii_uppercase())
                                                .cloned();
                                        }
                                    }
                                }
                                errors.first().cloned()
                            })
                            .unwrap_or_else(|| errors[0].clone());
                        let enum_base = outer.split('<').next().unwrap_or(&outer);
                        return format!(
                            "(match {rendered} {{ Ok(_ok) => _ok, Err(_err) => return Err({enum_base}.From_{err_ty}(_err)) }})"
                        );
                    }
                }
                if self.error_union.is_none() {
                    if let (Some(outer_err), Some(errs)) = (self.current_failure.clone(), self.call_errors(inner)) {
                        if errs.len() == 2
                            && errs[0] == outer_err
                            && errs[1].len() == 1
                            && errs[1].as_bytes()[0].is_ascii_uppercase()
                        {
                            let rendered = self.fallible_expr(inner);
                            return format!(
                                "(match {rendered} {{ Ok(_ok) => _ok, Err(.From_{outer_err}(_err)) => return Err(_err), Err(.From_{}(_err)) => return Err(_err) }})",
                                errs[1]
                            );
                        }
                    }
                }
                self.propagate_errors(inner);
                let rendered = if let Expr::Call { callee, type_args, args, .. } = inner.as_ref() {
                    if matches!(expected_ty, Some("i64" | "i32" | "u64" | "bool" | "Vec<_BloodText>" | "Vec<String>")) {
                        self.json_call_with_expected(callee, type_args, args, expected_ty)
                            .unwrap_or_else(|| self.fallible_expr(inner))
                    } else {
                        self.fallible_expr(inner)
                    }
                } else {
                    self.fallible_expr(inner)
                };
                format!("{rendered}?")
            },
            Expr::Is(scrut, pat, _) => {
                let s = self.inspected(scrut);
                let s = if self.infer_expr_type(scrut).as_deref() == Some("_BloodOptionalText") {
                    format!("{s}.view()")
                } else {
                    s
                };
                let p = self.pattern_at(pat,self.infer_expr_type(scrut).as_deref());
                format!("(match {s} {{ {p} => true, _ => false }})")
            }
            Expr::Catch(scrut, arms, _) => {
                if let Some(fallback)=self.optional_fallback(scrut,arms){return fallback;}
                let mut scoped=None;
                let mut success = "Ok(_ok) => _ok".to_owned();
                let mut target = scrut.as_ref();
                let block = match target {
                    Expr::Unary("try", body, _) => body.as_ref(),
                    other => other,
                };
                if let Expr::Block(stmts, _) = block {
                        match stmts.as_slice() {
                            [Stmt::Expr(Expr::TryQ(call, _))] => target = call,
                            [Stmt::Expr(Expr::DotVariant {name, args:Some(values), ..})] => {
                                if let [Expr::TryQ(call,_)] = values.as_slice() {
                                    target = call;
                                    success = format!("Ok(_ok) => .{}(_ok)", safe_ident(name));
                                }
                            }
                            [Stmt::Expr(Expr::TryQ(call,_)),Stmt::Expr(value)] if matches!(value,Expr::Bool(..)|Expr::Int(..)|Expr::Str(..)|Expr::DotVariant{args:None,..})=>{
                                target=call;
                                success=format!("Ok(_) => {}",self.render_expr(value,expected_ty));
                            }
                            [Stmt::Expr(Expr::TryQ(call,_)),Stmt::Expr(Expr::DotVariant{name,args:Some(values),..})] if name == "Ok" && values.len() == 1 => {
                                target=call;
                                success=format!("Ok(_) => Ok({})",self.render_expr(&values[0], expected_ty.and_then(|t| variant_input("Ok", Some(t)))));
                            }
                            [Stmt::Let { pat, init: Expr::TryQ(call, _), .. }, tail @ ..]
                                if tail.len() <= 1 && !matches!(tail, [Stmt::Expr(Expr::TryQ(..))]) =>
                            {
                                target = call;
                                let mut scope = BTreeMap::new();
                                bind_match_pat_type(
                                    pat,
                                    variant_input("Ok", self.infer_expr_type(call).as_deref()),
                                    &mut scope,
                                );
                                self.local_types.push(scope);
                                success = format!("Ok({}) => {{ {} }}", self.render_pattern(pat), self.render_inline_block(tail));
                                self.local_types.pop();
                            }
                            _ => {
                                if let Some(name)=arms.iter().find_map(|arm| {
                                    match &arm.pat {
                                        Pattern::Record{path,..}=> {
                                            let key = self.record_name(path,None)?;
                                            if let Some((owner,variant))=key.rsplit_once('.') {
                                                if self.variants.get(variant).is_some_and(|set|set.contains(owner)){
                                                    return Some(owner.to_owned());
                                                }
                                            }
                                            Some(key)
                                        },
                                        Pattern::Ident(name) if self.defaults.contains_key(name)=>Some(safe_ident(name)),
                                        _=>None,
                                    }
                                }){
                                    scoped=Some(self.attempt(stmts,&name,expected_ty));
                                }
                            }
                        }
                }
                let multi = self.call_errors(target);
                let result = self.infer_expr_type(target);
                let decoded = result.as_deref() == Some(&self.decoded_result());
                let numeric = result.is_some_and(|t| t.ends_with(", _BloodNumError>"));
                let s = scoped.or_else(||self.conditional_result(target)).unwrap_or_else(||self.fallible_expr(target));
                let mut rendered = vec![success];
                for arm in arms {
                    if let Expr::Rethrow(line) = arm.body {
                        if !matches!(arm.pat, Pattern::Wild) || arm.guard.is_some() {
                            self.em.diag("M_BLOOD_MULTI_FAILS",line,"rethrow with an explicit pattern or guard");
                            continue;
                        }
                        let value = if self.in_test_body {
                            "Err(_) => { assert false; return }".to_owned()
                        } else if self.error_union.is_none() {
                            if let (Some(outer_err), Some(errs)) = (&self.current_failure, multi.as_deref()) {
                                if errs.contains(outer_err) {
                                    format!("Err(.From_{outer_err}(_blood_error)) => {{ return Err(_blood_error) }}")
                                } else {
                                    "Err(_blood_error) => { return Err(_blood_error) }".to_owned()
                                }
                            } else {
                                "Err(_blood_error) => { return Err(_blood_error) }".to_owned()
                            }
                        } else {
                            "Err(_blood_error) => { return Err(_blood_error) }".to_owned()
                        };
                        rendered.push(value);
                        continue;
                    }
                    let p = self.catch_pattern(&arm.pat,multi.as_deref());
                    let p = if is_checked_int_expr(target) && p == "std.Overflow" { "_".to_owned() } else { p };
                    let decoded_ty=if self.compact_text {"_BloodText"} else {"String"};
                    let mut scope=BTreeMap::new();
                    self.bind_record_fields(&arm.pat,None,&mut scope);
                    self.local_types.push(scope);
                    let b = self.render_expr(&arm.body, if decoded { Some(decoded_ty) } else { expected_ty });
                    let kind = match &arm.pat {
                        Pattern::Record { path, fields, rest: true } if (numeric || decoded) && fields.is_empty()
                            && path.len() == 2 && path[0] == "std" => Some(path[1].as_str()),
                        _ => None,
                    };
                    let guard = arm.guard.as_ref().map(|g| self.render_expr(g, Some("bool")));
                    self.local_types.pop();
                    match kind {
                        Some("Overflow") => {
                            let and = guard.map(|g| format!(" && ({g})")).unwrap_or_default();
                            rendered.insert(1, format!("Err(_error) if _error.kind == .Overflow{and} => {b}"));
                        }
                        _ => {
                            let pat = if kind == Some("Malformed") { "_" } else { &p };
                            let suffix = guard.map(|g| format!(" if {g}")).unwrap_or_default();
                            rendered.push(format!("Err({pat}){suffix} => {b}"));
                        }
                    }
                }
                if let Some(errs) = multi.as_deref() {
                    if errs.iter().any(|e| e.len() == 1 && e.as_bytes()[0].is_ascii_uppercase()) {
                        let closure_fails_err = matches!(target, Expr::Call { args, .. } if args.last().is_some_and(|(_, _, a)| matches!(a, Expr::Closure { body, .. } if self.infer_closure_error(body).is_some_and(|e| errs.contains(&e)))));
                        if closure_fails_err && rendered.len() >= 2 {
                            let body = rendered[1].split_once(" => ").map(|(_, b)| b).unwrap_or("false");
                            rendered.push(format!("Err(.From_E(_blood_e)) => {{ let _ = _blood_e\n{body} }}"));
                        } else {
                            let fallback = match expected_ty {
                                Some("bool") => "\nfalse",
                                Some("i64") => "\n0i64",
                                Some("u64") => "\n0u64",
                                _ => "",
                            };
                            rendered.push(format!("Err(_) => {{ assert false{fallback} }}"));
                        }
                    }
                }
                format!("match {s} {{ {} }}", rendered.join(", "))
            }
            Expr::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                let text_owner = if expected_ty.is_none() && else_body.is_some() {
                    self.infer_expr_type(expr)
                        .filter(|ty| matches!(ty.as_str(), "String" | "_BloodText"))
                } else {
                    None
                };
                let expected_ty = expected_ty.or(text_owner.as_deref());
                if matches!(cond.as_ref(), Expr::Binary("&&", ..)) {
                    let mut parts = Vec::new();
                    split_and(cond, &mut parts);
                    if parts.iter().any(|p| matches!(p, Expr::Is(..))) {
                        let fallback = else_body.as_ref().map(|el| match el.as_ref() {
                            Expr::Block(estmts, _) => self.render_block_with_type(estmts, expected_ty),
                            other => self.render_expr(other, expected_ty),
                        });
                        let mut scopes = 0usize;
                        for part in &parts {
                            let mut scope = BTreeMap::new();
                            if let Expr::Is(value, pat, _) = part {
                                let ty = self.infer_expr_type(value);
                                bind_match_pat_type(pat, ty.as_deref(), &mut scope);
                                self.bind_record_fields(pat, ty.as_deref(), &mut scope);
                            }
                            self.local_types.push(scope);
                            scopes += 1;
                        }
                        let mut body = self.render_block_with_type(then_body, expected_ty);
                        for part in parts.into_iter().rev() {
                            self.local_types.pop();
                            scopes -= 1;
                            let c = if let Expr::Is(value, pat, _) = part {
                                let scrut = self.render_expr(value, None);
                                let scrut = if self.infer_expr_type(value).as_deref() == Some("_BloodOptionalText") {
                                    format!("{scrut}.view()")
                                } else {
                                    scrut
                                };
                                format!(
                                    "let {} = {scrut}",
                                    self.pattern_at(pat, self.infer_expr_type(value).as_deref()),
                                )
                            } else {
                                self.render_expr(part, Some("bool"))
                            };
                            body = if let Some(fb) = fallback.as_deref() {
                                format!("if {c} {{ {body} }} else {{ {fb} }}")
                            } else {
                                format!("if {c} {{ {body} }}")
                            };
                        }
                        debug_assert_eq!(scopes, 0);
                        return body;
                    }
                }
                let c = if let Expr::Is(value, pat, _) = cond.as_ref() {
                    let scrut = self.render_expr(value, None);
                    let scrut = if self.infer_expr_type(value).as_deref() == Some("_BloodOptionalText") {
                        format!("{scrut}.view()")
                    } else {
                        scrut
                    };
                    format!("let {} = {scrut}", self.pattern_at(pat,self.infer_expr_type(value).as_deref()))
                } else { self.render_expr(cond, Some("bool")) };
                let mut scope=BTreeMap::new();
                if let Expr::Is(value,pat,_) = cond.as_ref() {
                    let ty=self.infer_expr_type(value);
                    bind_match_pat_type(pat,ty.as_deref(),&mut scope);
                    self.bind_record_fields(pat,ty.as_deref(),&mut scope);
                }
                self.local_types.push(scope);
                let t = self.render_block_with_type(then_body, expected_ty);
                self.local_types.pop();
                match else_body {
                    Some(el) => {
                        let e = match el.as_ref() {
                            Expr::Block(estmts, _) => self.render_block_with_type(estmts, expected_ty),
                            other => self.render_expr(other, expected_ty),
                        };
                        format!("if {c} {{ {t} }} else {{ {e} }}")
                    }
                    None => format!("if {c} {{ {t} }}"),
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let s = self.match_scrutinee_or_clone(
                    scrutinee,
                    expected_ty.or(self.infer_expr_type(expr).as_deref()),
                );
                let ty = self.infer_expr_type(scrutinee);
                let s = if ty.as_deref() == Some("_BloodOptionalText") {
                    format!("{s}.view()")
                } else {
                    s
                };
                let mut parts = Vec::with_capacity(arms.len());
                let owned = if expected_ty.is_none() {
                    self.infer_expr_type(expr)
                        .filter(|ty| matches!(ty.as_str(), "_BloodText" | "String"))
                } else {
                    None
                };
                let expected_ty = expected_ty.or(owned.as_deref());
                for arm in arms {
                    let mut scope=BTreeMap::new();
                    bind_match_pat_type(&arm.pat,ty.as_deref(),&mut scope);
                    self.bind_record_fields(&arm.pat,ty.as_deref(),&mut scope);
                    let changed = self.mutated_bindings(&arm.body,scope.keys());
                    self.local_types.push(scope);
                    let p = self.pattern_at(&arm.pat, ty.as_deref());
                    let b = self.render_arm(&arm.body, expected_ty, &changed);
                    if let Some(g) = &arm.guard {
                        let gs = self.render_expr(g, Some("bool"));
                        parts.push(format!("{p} if {gs} => {b}"));
                    } else {
                        parts.push(format!("{p} => {b}"));
                    }
                    self.local_types.pop();
                }
                format!("match {s} {{ {} }}", parts.join(", "))
            }
            Expr::Paren(inner, _) => format!("({})", self.render_expr(inner, expected_ty)),
            Expr::Block(stmts, _) => format!("{{ {} }}", self.render_block_with_type(stmts,expected_ty)),
            Expr::Closure { params, annotations, body, .. } => {
                let declared=annotations.iter().map(|t|t.as_ref().map(|ty|self.fmt_type(ty))).collect::<Vec<_>>();
                let inputs: Vec<_> = expected_ty
                    .and_then(|t| t.strip_prefix("fn("))
                    .and_then(|t| t.rsplit_once(") -> "))
                    .map(|(types, _)| type_components(types).collect())
                    .unwrap_or_default();
                let mut scope = BTreeMap::new();
                // A generic view passed straight through an identity closure
                // gets its concrete scalar width from the callback's result.
                if let ([Pattern::Ident(arg)], [Stmt::Expr(Expr::Ident(value, _))], [input]) =
                    (params.as_slice(), body.as_slice(), inputs.as_slice())
                {
                    if arg == value && input.starts_with("view ") {
                        if let Some((_, ret)) = expected_ty.and_then(|ty| ty.rsplit_once(") -> ")) {
                            if is_int_type_name(ret) || is_float_type_name(ret) || ret == "bool" {
                                let id = safe_ident(arg);
                                return format!("|{id}: view {ret}| {{ {id}.copied() }}");
                            }
                        }
                    }
                }
                let mut reads = String::new();
                let ps: Vec<String> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let ty = inputs
                            .get(i)
                            .copied()
                            .or_else(|| declared.get(i)?.as_deref())
                            .unwrap_or("");
                        let value = ty.trim_start_matches("mut ");
                        if let (Some(inner),Pattern::Ident(name))=(value.strip_prefix("view ").filter(|t|is_int_type_name(t)||is_float_type_name(t)||*t=="bool"),p) {
                            let id=safe_ident(name);
                            reads.push_str(&format!("let {id} = {id}.copied()\n"));
                            bind_match_pat_type(p, Some(inner), &mut scope);
                        } else if !value.is_empty() {
                            bind_match_pat_type(p, Some(value), &mut scope);
                        }
                        let mode = if value == ty { "" } else { "mut " };
                        format!("{mode}{}", self.render_pattern(p))
                    })
                    .collect();
                self.local_types.push(scope);
                let visitor = expected_ty
                    .is_some_and(|t| t.starts_with("fn(") && t.contains(") -> Result<"));
                let rendered = if visitor {
                    self.visitor_closure(body, &ps, &reads, expected_ty)
                } else {
                    let bs = self.render_inline_block(body);
                    format!("|{}| {{ {reads}{bs} }}", ps.join(", "))
                };
                self.local_types.pop();
                rendered
            }
            Expr::Provide {
                providers,
                body,
                line,
            } => self.render_provide(providers, body, *line, expected_ty),
            Expr::SpecialBlock { kind, body, line } if kind == "std.tasks.PoolTasks" => {
                let (regular, testing) = self.scheduler_grant;
                if !regular && !(testing && self.in_test_body) {
                    self.em.diag("M_BLOOD_SCHEDULER",*line,"PoolTasks requires .Scheduler in package.blood");
                    return "_blood_missing_scheduler_grant()".into()
                }
                self.task_scope();
                let outer = std::mem::replace(&mut self.pool_in_scope, true);
                let inner = self.render_inline_block(body);
                self.pool_in_scope = outer;
                format!("{{ let _blood_pool = _BloodPool {{}}\nwith {{ Tasks:_blood_pool }} {{ {inner} }} }}")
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
        self.render_block_with_type(stmts,None)
    }

    fn render_block_with_type(&mut self, stmts:&[Stmt],expected:Option<&str>)->String {
        if stmts.len() == 1 {
            if let Stmt::Expr(e) = &stmts[0] {
                return self.render_expr(e, expected);
            }
        }
        // Keep diagnostics, generated helpers and the symbol index shared.
        // Only lexical bindings, comments and the output buffer are local.
        let comments = std::mem::take(&mut self.em.comments);
        let output = std::mem::take(&mut self.em.out);
        let aliases = self.view_aliases.clone();
        self.local_types.push(BTreeMap::new());
        for (i,st) in stmts.iter().enumerate() {
            if let Stmt::Expr(value)=st {
                if expected.is_some() && i+1==stmts.len() {
                    let result=self.render_expr(value, expected);
                    self.em.writeln(&result);
                    continue;
                }
            }
            self.emit_stmt(st, false);
        }
        self.local_types.pop();
        self.view_aliases = aliases;
        self.em.comments = comments;
        std::mem::replace(&mut self.em.out, output)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_as_usize(&mut self, expr: &Expr) -> String {
        let ty = self.infer_expr_type(expr);
        if matches!(expr, Expr::If { .. } | Expr::Match { .. } | Expr::Block(..)) {
            let width = ty
                .as_deref()
                .filter(|t| is_int_type_name(t))
                .unwrap_or("u64");
            let value = self.render_expr(expr, Some(width));
            return if width == "usize" {
                format!("({value})")
            } else {
                format!("({value}).to_usize()")
            };
        }
        if ty.as_deref().is_some_and(|t| t != "usize" && is_int_type_name(t)) ||
            (ty.is_none() && matches!(expr, Expr::Ident(..) | Expr::Field(..) | Expr::Binary(..) | Expr::Call { .. })) {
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
        if let Expr::Field(base, method, _) = callee {
            if matches!(method.as_str(), "to_u8" | "to_i8" | "to_u16" | "to_i16") && args.is_empty()
                && matches!(self.infer_expr_type(base).as_deref(), Some("f32" | "f64")) {
                return format!("{}.trunc_i32().{method}()", self.render_expr(base, None));
            }
        }
        if let Expr::Field(owner, method, _) = callee {
            if method == "to_owned"
                && args.is_empty()
                && self
                    .infer_expr_type(owner)
                    .is_some_and(|t| is_float_type_name(&t) || is_int_type_name(&t) || t == "bool")
            {
                return self.render_expr(owner, None);
            }
            if method=="clone" && args.is_empty() {
                if let Some(ty) = self.infer_expr_type(owner) {
                    let inner=ty.strip_prefix("Vec<").and_then(|s|s.strip_suffix('>')).unwrap_or(&ty);
                    if inner != "BigInt" && (self.equality.contains(inner)||self.aggregates.contains_key(inner)||self.defaults.contains_key(inner)) {
                        let value=self.render_expr(owner,None);
                        return self.clone_value(&ty,&value);
                    }
                }
            }
        }
        if let Some(call)=self.worker_call(callee,type_args,args){return call}
        if let Some(call) = self.handle_call(callee, type_args, args) { return call; }
        if let Some(call) = self.json_call(callee,type_args,args) { return call; }
        if let Some(call) = self.verify_call(callee, args) {return call;}
        if let Some(call) = self.standard_call(callee,type_args,args) {return call;}
        if intrinsics::path(callee).as_deref()==Some("std.BinaryHeap.from_vec"){
            if let Some(code)=self.render_max_heap(args){return code}
        }
        if let Some(call) = self.render_builtin(callee, args) { return call; }
        let resolved = self.namespace_value(callee).map(|name| {
            if let Some((owner, member)) = name.rsplit_once('.') {
                Expr::Field(
                    Box::new(Expr::Ident(owner.to_owned(), _line)),
                    member.to_owned(),
                    _line,
                )
            } else {
                Expr::Ident(name, _line)
            }
        });
        let callee = resolved.as_ref().unwrap_or(callee);
        // Rewrite `Vec.with_capacity<T>(n)` and `Map.with_capacity<K, V>(n)` to take `usize`.
        if let Expr::Field(owner, meth, _) = callee {
            if let Expr::Ident(n, _) = owner.as_ref() {
                if matches!(n.as_str(), "Vec" | "Map") && meth == "with_capacity" {
                    let ta = if type_args.is_empty() {
                        String::new()
                    } else {
                        let mut ts: Vec<String> =
                            type_args.iter().map(|t| self.type_argument(t)).collect();
                        if n == "Map" && ts.first().is_some_and(|t| t == "str") {
                            ts[0] = "String".into();
                        }
                        format!(".<{}>", ts.join(", "))
                    };
                    let arg = args
                        .first()
                        .map(|(_, _, e)| self.render_as_usize(e))
                        .unwrap_or_default();
                    return format!("{n}{ta}.with_capacity({arg})");
                }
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
            if matches!(meth.as_str(), "truncate" | "reserve") && args.len() == 1 {
                return self.buffer_size_call(owner, meth, &args[0].2);
            }
            // Rewrite `x.checked_add(v)` when inside `try` -> Slime's Option already works with match;
            // normalize `.view_of_mut()` / `.view_of()` on passed slices to receiver directly.
            if matches!(meth.as_str(), "view_of" | "view_of_mut") && args.is_empty()
                && !self.infer_expr_type(owner).is_some_and(|ty|self.fn_ret_types.contains_key(&safe_ident(&format!("{ty}.{meth}")))) {
                return self.render_expr(owner, None);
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

        if type_args.is_empty() {
            if let Some(value) = self.qualified_call(callee, args) {
                return value;
            }
        }
        // A trait-qualified call on a constrained type parameter carries
        // its receiver explicitly. Slime selects the bound at the receiver.
        let dispatch;
        let static_call = if let Expr::Field(owner, method, line) = callee {
            if let Expr::Ident(name, _) = owner.as_ref() {
                self.borrowed_methods
                    .static_receiver(name, method)
                    .filter(|_| self.lookup_type(name).is_none())
                    .map(|ty| Expr::Field(Box::new(Expr::Ident(ty, *line)), method.clone(), *line))
            } else {
                None
            }
        } else {
            None
        };
        let (callee, args) = match (static_call.as_ref().unwrap_or(callee), args) {
            (Expr::Field(owner, method, line), [(_, _, receiver), rest @ ..])
                if matches!(owner.as_ref(), Expr::Ident(name, _)
                    if self.lookup_type(name).is_none() && self.infer_expr_type(receiver)
                        .is_some_and(|ty| self.borrowed_methods.has_bound(&ty, name))) =>
            {
                dispatch = Expr::Field(Box::new(receiver.clone()), method.clone(), *line);
                (&dispatch, rest)
            }
            (resolved, inputs) => (resolved, inputs),
        };
        let callee_s = self.render_expr(callee, None);
        let (ptypes, pmuts) = match callee {
            Expr::Field(owner,method,_) if intrinsics::path(owner).is_some_and(|s| {
                let leaf = s.rsplit('.').next().unwrap_or("");
                self.defaults.contains_key(leaf)
                    || self.aggregates.contains_key(leaf)
                    || self.ord_unit_enums.contains_key(leaf)
                    || self.variants.values().any(|owners| owners.contains(leaf))
            }) => {
                let ty=intrinsics::path(owner).unwrap_or_default();
                let name=safe_ident(&format!("{}.{}",ty.rsplit('.').next().unwrap_or(""),method));
                (self.fn_param_types.get(&name).cloned().unwrap_or_default(),self.fn_param_muts.get(&name).cloned().unwrap_or_default())
            }
            Expr::Field(owner, method, _) if method == "object" && self.infer_expr_type(owner).as_deref() == Some("_BloodJsonWriter") => {
                (vec!["fn(mut _BloodJsonWriter) -> Result<(), _>".into()], vec![false])
            }
            Expr::Field(owner,method,_) => {
                let ty = self.infer_expr_type(owner).unwrap_or_default();
                if method=="push" && args.len()==1 {
                    if let Some(ty)=self.infer_expr_type(owner){
                        if let Some(elem)=ty.strip_prefix("Vec<").and_then(|s|s.strip_suffix('>')) {
                            if matches!(args[0].2,Expr::DotVariant{..}) {
                                return format!("{callee_s}({})",self.render_expr(&args[0].2,Some(elem)));
                            }
                            if self.compact_text && elem == "_BloodText" {
                                let recv = self.render_expr(owner, None);
                                let val = self.render_expr(&args[0].2, Some(elem));
                                self.declare(
                                    "vec_push_text",
                                    "fn _blood_vec_push_text(mut v: Vec<_BloodText>, take x: _BloodText) {
    if v.capacity() == 0usize { v.reserve(4usize) }
    v.push(x)
}",
                                );
                                return format!("_blood_vec_push_text(mut {recv}, take {val})");
                            }
                        }
                    }
                }
                self.method_inputs(&ty, method, type_args)
            }
            Expr::Ident(n, _) => {
                let sn = safe_ident(n);
                (
                    self.fn_param_types.get(&sn).cloned().unwrap_or_default(),
                    self.fn_param_muts.get(&sn).cloned().unwrap_or_default(),
                )
            }
            _ => (Vec::new(), Vec::new()),
        };

        let (loans, mut out_args) = self.call_inputs(callee, args, &ptypes, &pmuts);
        self.extend_cursor_call(callee, &mut out_args);
        if let Expr::Field(owner, method, _) = callee {
            if self.infer_expr_type(owner).as_deref() == Some("_BloodJsonPull")
                && matches!(
                    method.as_str(),
                    "at_end"
                        | "peek_kind"
                        | "enter_array"
                        | "enter_object"
                        | "next_elem_kind"
                        | "next_field_key"
                        | "read_str_raw"
                        | "read_str"
                        | "read_raw"
                        | "skip_value"
                        | "read_null"
                        | "read_i64"
                        | "read_f64"
                )
            {
                let key = self.render_expr(owner, None);
                if let Some(src) = self.pull_sources.get(&key) {
                    out_args.insert(0, src.clone());
                }
            }
        }
        for (idx, (_, _, a)) in args.iter().enumerate() {
            if ptypes.get(idx).is_some_and(|t| t == "_BloodJsonPull") {
                let key = self.render_expr(a, None);
                if let Some(src) = self.pull_sources.get(&key) {
                    out_args.push(src.clone());
                }
            }
        }
        if self.calls_crypto_fn(callee) {
            let prov = self
                .active_crypto_provider
                .clone()
                .unwrap_or_else(|| "_BloodCryptoProvider.Unaudited".into());
            out_args.push(prov);
        }
        if !self.needs_pool.is_empty() && self.calls_pool_function(callee) {
            self.require_pool(callee.line());
        }
        let ta = if type_args.is_empty() {
            String::new()
        } else {
            let mut ts: Vec<String> = type_args.iter().map(|t| self.type_argument(t)).collect();
            if ts.first().is_some_and(|t| t == "str")
                && matches!(
                    intrinsics::path(callee).as_deref(),
                    Some("Map.new" | "Map.with_capacity")
                )
            {
                ts[0] = "String".into();
            }
            format!(".<{}>", ts.join(", "))
        };
        let call = self
            .projected_call(callee, args, &out_args)
            .unwrap_or_else(|| format!("{callee_s}{ta}({})", out_args.join(", ")));
        if loans.is_empty() {
            call
        } else {
            format!("{{ {}\n{call} }}", loans.join("\n"))
        }
    }

    fn render_shift_count(&mut self, expr: &Expr) -> String {
        let ty = self.infer_expr_type(expr);
        let value = self.render_expr(expr, ty.as_deref().or(Some("u32")));
        if ty.as_deref().is_some_and(|t| t != "u32" && is_int_type_name(t)) {
            format!("({value}).to_u32()")
        } else { value }
    }

    fn render_binary(
        &mut self,
        op: &str,
        lhs: &Expr,
        rhs: &Expr,
        expected_ty: Option<&str>,
    ) -> String {
        if op=="&&" {
            let mut parts=Vec::new();
            split_and(lhs,&mut parts);
            if parts.iter().any(|e|matches!(e,Expr::Is(..))) {
                for part in &parts {
                    let mut scope=BTreeMap::new();
                    if let Expr::Is(scrut,pat,_)=part {
                        let ty=self.infer_expr_type(scrut);
                        bind_match_pat_type(pat,ty.as_deref(),&mut scope);
                        self.bind_record_fields(pat,ty.as_deref(),&mut scope);
                    }
                    self.local_types.push(scope);
                }
                let mut cond=self.render_expr(rhs,Some("bool"));
                for part in parts.into_iter().rev() {
                    self.local_types.pop();
                    if let Expr::Is(scrut,pat,_)=part {
                        let subject=self.inspected(scrut);
                        let p=self.pattern_at(pat,self.infer_expr_type(scrut).as_deref());
                        cond=format!("(match {subject} {{ {p} => {cond}, _ => false }})");
                    } else {
                        let test=self.render_expr(part,Some("bool"));
                        cond=format!("({test} && {cond})");
                    }
                }
                return cond;
            }
        }
        if op=="|" {
            let mut choices=vec![rhs];
            let mut first=lhs;
            while let Expr::Binary("|",left,right,_)=first {
                choices.push(right);
                first=left;
            }
            if let Expr::Is(scrut,pattern,_)=first {
                if choices.iter().all(|v|matches!(v, Expr::DotVariant{args:None,..})) {
                    let subject=self.render_expr(scrut,None);
                    let mut patterns=vec![self.render_pattern(pattern)];
                    patterns.extend(choices.iter().rev().map(|e|self.render_expr(e,None)));
                    return format!("(match {subject} {{ {} => true, _ => false }})", patterns.join(" => true, "));
                }
            }
        }
        let lt = self.infer_expr_type(lhs);
        let rt = self.infer_expr_type(rhs);
        if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=") {
            if let (Some(left), Some(right)) = (lt.as_deref(), rt.as_deref()) {
                if left == right && matches!(op, "<" | "<=" | ">" | ">=") {
                    if let Some(variants) = self.ord_unit_enums.get(left).cloned() {
                        let helper = format!("_blood_ord_rank_{left}");
                        let arms = variants
                            .iter()
                            .enumerate()
                            .map(|(i, v)| format!(".{v} => {i}u32"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.declare(
                            &helper,
                            &format!("fn {helper}(v: {left}) -> u32 {{ match v {{ {arms} }} }}"),
                        );
                        return format!(
                            "{helper}({}) {op} {helper}({})",
                            self.render_expr(lhs, Some(left)),
                            self.render_expr(rhs, Some(right))
                        );
                    }
                }
                let widths = ["u8", "u16", "u32", "u64"];
                if let (Some(a), Some(b)) = (
                    widths.iter().position(|t| *t == left),
                    widths.iter().position(|t| *t == right),
                ) {
                    if a != b {
                        let l = self.render_expr(lhs, Some(left));
                        let r = self.render_expr(rhs, Some(right));
                        return if a < b {
                            format!("({l}).to_{right}() {op} {r}")
                        } else {
                            format!("{l} {op} ({r}).to_{left}()")
                        };
                    }
                }
            }
        }
        if op == "==" || op == "!=" {
            let neg = if op == "!=" { "!" } else { "" };
            if lt.as_deref() == Some("_BloodOptionalText") {
                if let Expr::DotVariant { name, args, .. } = rhs {
                    if name == "None" && args.is_none() {
                        let a = self.render_expr(lhs, None);
                        return if op == "!=" {
                            format!("{a}.is_some()")
                        } else {
                            format!("{a}.is_none()")
                        };
                    }
                    if name == "Some" {
                        if let Some([expected]) = args.as_deref() {
                            let a = self.render_expr(lhs, None);
                            let w = self.render_expr(expected, Some("str"));
                            return format!("{neg}{a}.eq_opt_str({w})");
                        }
                    }
                }
                if rt.as_deref() == Some("_BloodOptionalText") {
                    let a = self.render_expr(lhs, None);
                    let b = self.render_expr(rhs, None);
                    return format!("{neg}{a}.eq_opt({b})");
                }
            }
            if rt.as_deref() == Some("_BloodOptionalText") {
                if let Expr::DotVariant { name, args, .. } = lhs {
                    if name == "None" && args.is_none() {
                        let b = self.render_expr(rhs, None);
                        return if op == "!=" {
                            format!("{b}.is_some()")
                        } else {
                            format!("{b}.is_none()")
                        };
                    }
                    if name == "Some" {
                        if let Some([expected]) = args.as_deref() {
                            let b = self.render_expr(rhs, None);
                            let w = self.render_expr(expected, Some("str"));
                            return format!("{neg}{b}.eq_opt_str({w})");
                        }
                    }
                }
            }
        }
        let plain =
            !matches!(rhs, Expr::DotVariant { .. }) && !matches!(lhs, Expr::DotVariant { .. });
        if plain
            && matches!(op, "==" | "!=")
            && [lt.as_deref(), rt.as_deref()].contains(&Some("_BloodText"))
        {
            return format!(
                "{} {op} {}",
                self.render_expr(lhs, Some("str")),
                self.render_expr(rhs, Some("str"))
            );
        }
        if plain
            && matches!(op, "==" | "!=")
            && [lt.as_deref(), rt.as_deref()]
                .iter()
                .any(|ty| matches!(ty, Some("Vec<u8>" | "[u8]")))
        {
            self.declare_bytes_eq();
            let prefix = if op == "!=" { "!" } else { "" };
            return format!("{prefix}_blood_bytes_eq({}, {})", self.render_expr(lhs,Some("[u8]")), self.render_expr(rhs,Some("[u8]")));
        }
        if matches!(op, "==" | "!=") {
            if let Expr::DotVariant{name,args:Some(values),..}=rhs {
                if let [expected]=values.as_slice() {
                    if name=="Some" && matches!(lt.as_deref(),Some("Option<String>"|"Option<_BloodText>")) {
                        let actual=self.render_expr(lhs,None);
                        let wanted=self.render_expr(expected,Some("str"));
                        let neg=if op=="!=" {"!"} else {""};
                        let ty=lt.as_deref().unwrap_or("Option<String>");
                        self.declare("optional_text_eq",&format!("fn _blood_optional_text_eq(value: {ty}, wanted: str) -> bool {{
    match value {{ .Some(text) => text.as_str() == wanted, .None => false }}
}}"));
                        return format!("{neg}_blood_optional_text_eq({actual}, {wanted})");
                    }
                    if matches!(name.as_str(),"Some"|"Ok"|"Err") && self.infer_expr_type(expected).is_some_and(|t|self.equality.contains(&t)) {
                        let a=self.render_expr(lhs,None);
                        let b=self.render_expr(expected,None);
                        let neg=if op=="!=" {"!"} else {""};
                        return format!("{neg}{{ let _blood_actual = {a}\nlet _blood_expected = {b}\nmatch _blood_actual {{ .{name}(_blood_payload) => _blood_payload.eq(_blood_expected), _ => false }} }}");
                    }
                }
            }
        }
        if matches!(op, "==" | "!=") && lt.is_none() && rt.as_ref().is_some_and(|t|self.equality.contains(t)) {
            let prefix=if op=="!=" { "!" } else { "" };
            return format!("{prefix}{}.eq({})",self.render_expr(lhs,None),self.render_expr(rhs,None));
        }
        if matches!(op, "==" | "!=") && (lt == rt || rt.is_none() || matches!(rhs, Expr::DotVariant { .. })) {
            if let Some(name) = lt.as_ref().filter(|t| self.aggregates.get(*t).is_some_and(|e| derives_eq(&e.attrs))) {
                let helper = self.declare_enum_eq(name);
                let prefix = if op == "!=" { "!" } else { "" };
                return format!("{prefix}{helper}({}, {})", self.render_expr(lhs, Some(name)), self.render_expr(rhs, Some(name)));
            }
        }
        if matches!(op, "==" | "!=") && (lt == rt || rt.is_none()) && !matches!(rhs,Expr::DotVariant{..}) {
            if lt.as_ref().is_some_and(|t|self.equality.contains(t)) {
                let prefix = if op == "!=" { "!" } else { "" };
                return format!("{prefix}{}.eq({})", self.render_expr(lhs,None),self.render_expr(rhs,None));
            }
            if let Some(name) = lt.as_ref().filter(|t| self.view_eq.contains(*t) || self.eq_structs.contains(*t)) {
                let helper = self.declare_struct_eq(name);
                let prefix = if op == "!=" { "!" } else { "" };
                return format!("{prefix}{helper}({}, {})", self.render_expr(lhs, Some(name)), self.render_expr(rhs, Some(name)));
            }
        }
        if let Some(s) = self.render_lanes(op, lhs, rhs, lt.as_deref(), rt.as_deref()) { return s; }
        let shared = if matches!(op, "&" | "|" | "^") {
            lt.as_deref()
                .filter(|t| is_int_type_name(t))
                .or_else(|| rt.as_deref().filter(|t| is_int_type_name(t)))
                .or_else(|| expected_ty.filter(|t| is_int_type_name(t)))
        } else {
            expected_ty
                .filter(|t| is_int_type_name(t) || is_float_type_name(t))
                .or_else(|| lt.as_deref().filter(|t| is_int_type_name(t) || is_float_type_name(t)))
                .or_else(|| rt.as_deref().filter(|t| is_int_type_name(t) || is_float_type_name(t)))
        };

        let l = self.render_expr(lhs, shared);
        let shift = matches!(op, "<<" | ">>");
        let r = if shift {
            self.render_shift_count(rhs)
        } else if matches!(rhs, Expr::DotVariant { .. }) {
            self.render_expr(rhs, lt.as_deref())
        } else {
            self.render_expr(rhs, shared)
        };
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

// Keep tuple and generic arguments together when deconstructing a payload.
fn type_components(s: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    s.split(move |c| match c {
        '(' | '<' | '[' => { depth += 1; false }
        ')' | '>' | ']' => { depth = depth.saturating_sub(1); false }
        ',' => depth == 0,
        _ => false,
    }).map(str::trim)
}

fn split_and<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    match expr {
        Expr::Paren(inner, _) => split_and(inner, out),
        Expr::Binary("&&", left, right, _) => {
            split_and(left, out);
            split_and(right, out);
        }
        other => out.push(other),
    }
}

fn variant_input<'a>(name: &str, expected: Option<&'a str>) -> Option<&'a str> {
    let types = match name {
        "Some" => expected?.strip_prefix("Option<"),
        "Ok" | "Err" => expected?.strip_prefix("Result<"),
        _ => None,
    }?
    .strip_suffix('>')?;
    type_components(types).nth(usize::from(name == "Err"))
}

fn bind_match_pat_type(pat: &Pattern, scrut_ty: Option<&str>, scope: &mut BTreeMap<String, String>) {
    let Some(st) = scrut_ty else { return };
    match pat {
        Pattern::Ident(var) => { scope.insert(safe_ident(var), st.to_owned()); }
        Pattern::Tuple(items) => {
            if let Some(inner) = st.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
                for (item, ty) in items.iter().zip(type_components(inner)) {
                    bind_match_pat_type(item, Some(ty), scope);
                }
            }
        }
        Pattern::Variant { name, args, .. } if args.len() == 1 => {
            let st = if st == "_BloodOptionalText" { "Option<str>" } else { st };
            bind_match_pat_type(&args[0], variant_input(name, Some(st)), scope);
        }
        _ => {}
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
    if raw=="std.json.Bad" {return "_BloodJsonBad".into()}
    if raw=="std.sys.IoError" {return "_BloodIoError".into()}
    if raw=="crypto.Error" {return "_BloodCryptoError".into()}
    safe_ident(raw.rsplit('.').next().unwrap_or(raw))
}

fn blood_std_const(ty: &str, name: &str) -> Option<&'static str> {
    match (ty, name) {
        ("u32", "MAX_U64") => Some("4294967295u64"),
        ("rand", "SPLITMIX_GAMMA") => Some("11400714819323198485u64"),
        ("bigint", "MAX_LIMBS") => Some("8388608u64"),
        ("f64", "INF") => Some("0x7ff0000000000000u64"),
        ("f64", "SIGN") => Some("0x8000000000000000u64"),
        ("f32", "SIGN") => Some("0x80000000u32"),
        ("f32", "PI") => Some("3.141592653589793f32"),
        ("f32", "TAU") => Some("6.283185307179586f32"),
        ("f32", "EPSILON") => Some("1.1920928955078125e-7f32"),
        ("f64", "EPSILON") => Some("2.220446049250313e-16f64"),
        ("f32", "MIN") => Some("f32.from_bits(0xff7fffffu32)"),
        ("f32", "MIN_POSITIVE") => Some("f32.from_bits(0x00800000u32)"),
        ("f64", "MIN") => Some("f64.from_bits(0xffefffffffffffffu64)"),
        ("f64", "MIN_POSITIVE") => Some("f64.from_bits(0x0010000000000000u64)"),
        ("f32", "MAX") => Some("3.4028234663852886e38f32"),
        ("f32", "NAN") => Some("f32.from_bits(0x7fc00000u32)"),
        ("f32", "INFINITY") => Some("f32.from_bits(0x7f800000u32)"),
        ("f32", "NEG_INFINITY") => Some("f32.from_bits(0xff800000u32)"),
        ("f64", "MAX") => Some("1.7976931348623157e308f64"),
        ("f64", "NAN") => Some("f64.from_bits(0x7ff8000000000000u64)"),
        ("f64", "INFINITY") => Some("f64.from_bits(0x7ff0000000000000u64)"),
        ("f64", "NEG_INFINITY") => Some("f64.from_bits(0xfff0000000000000u64)"),
        ("f64", "PI") => Some("3.141592653589793f64"),
        ("f64", "TAU") => Some("6.283185307179586f64"),
        ("u64", "MAX") => Some("18446744073709551615u64"),
        ("u64", "MIN") => Some("0u64"),
        ("i64", "MAX") => Some("9223372036854775807i64"),
        ("i64", "MIN") => Some("(-9223372036854775807i64 - 1i64)"),
        ("u8", "MAX") => Some("255u8"),
        ("u16", "MAX") => Some("65535u16"),
        ("u8", "MIN") => Some("0u8"),
        ("u16", "MIN") => Some("0u16"),
        ("u32", "MIN") => Some("0u32"),
        ("i8", "MAX") => Some("127i8"),
        ("i8", "MIN") => Some("(-127i8 - 1i8)"),
        ("i16", "MAX") => Some("32767i16"),
        ("i16", "MIN") => Some("(-32767i16 - 1i16)"),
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

fn stmts_call_decode(stmts: &[Stmt], param: &str) -> bool {
    stmts.iter().any(|s| match s {
        Stmt::Let { init: e, .. }
        | Stmt::Assign { value: e, .. }
        | Stmt::Expr(e)
        | Stmt::Return(Some(e), _)
        | Stmt::Fail(e, _)
        | Stmt::Assert(e, _, _) => expr_calls_decode(e, param),
        Stmt::Defer(e, _) | Stmt::ErrDefer(e, _) => expr_calls_decode(e, param),
        Stmt::For { iter, body, exhausted, .. } => {
            expr_calls_decode(iter, param)
                || stmts_call_decode(body, param)
                || exhausted.as_ref().is_some_and(|b| stmts_call_decode(b, param))
        }
        Stmt::While { cond, body, .. } => {
            expr_calls_decode(cond, param) || stmts_call_decode(body, param)
        }
        _ => false,
    })
}

fn expr_calls_decode(expr: &Expr, param: &str) -> bool {
    match expr {
        Expr::Call { callee, type_args, args, .. } => {
            let is_decode = matches!(callee.as_ref(), Expr::Ident(n, _) if n == "decode" || n == "decode_bytes")
                || matches!(callee.as_ref(), Expr::Field(_, m, _) if m == "decode" || m == "decode_bytes");
            let matches_param = type_args.iter().any(|t| fmt_type_static(t, &[]) == param);
            (is_decode && matches_param)
                || expr_calls_decode(callee, param)
                || args.iter().any(|(_, _, a)| expr_calls_decode(a, param))
        }
        Expr::TryQ(e, _) | Expr::Paren(e, _) | Expr::Unary(_, e, _) | Expr::Field(e, _, _) => {
            expr_calls_decode(e, param)
        }
        Expr::Binary(_, l, r, _) | Expr::Index(l, r, _) => {
            expr_calls_decode(l, param) || expr_calls_decode(r, param)
        }
        Expr::Block(stmts, _) | Expr::Closure { body: stmts, .. } => stmts_call_decode(stmts, param),
        Expr::If { cond, then_body, else_body, .. } => {
            expr_calls_decode(cond, param)
                || stmts_call_decode(then_body, param)
                || else_body.as_deref().is_some_and(|e| expr_calls_decode(e, param))
        }
        Expr::Match { scrutinee, arms, .. } | Expr::Catch(scrutinee, arms, _) => {
            expr_calls_decode(scrutinee, param)
                || arms.iter().any(|a| expr_calls_decode(&a.body, param))
        }
        Expr::Tuple(elems, _)
        | Expr::Array(elems, _)
        | Expr::DotVariant { args: Some(elems), .. } => {
            elems.iter().any(|e| expr_calls_decode(e, param))
        }
        Expr::StructLit { fields, base, .. } => {
            fields.iter().any(|(_, e)| expr_calls_decode(e, param))
                || base.as_deref().is_some_and(|e| expr_calls_decode(e, param))
        }
        _ => false,
    }
}

fn collect_reused_matches(stmts: &[Stmt]) -> BTreeSet<String> {
    let mut matched = BTreeSet::new();
    let mut other_reads = BTreeSet::new();
    scan_match_uses_stmts(stmts, &mut matched, &mut other_reads);
    matched.intersection(&other_reads).cloned().collect()
}

fn scan_match_uses_stmts(stmts: &[Stmt], matched: &mut BTreeSet<String>, other: &mut BTreeSet<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Let { init: e, .. }
            | Stmt::Assign { value: e, .. }
            | Stmt::Expr(e)
            | Stmt::Return(Some(e), _)
            | Stmt::Fail(e, _) => scan_match_uses_expr(e, matched, other),
            Stmt::Defer(e, _) | Stmt::ErrDefer(e, _) => scan_match_uses_expr(e, matched, other),
            Stmt::Assert(c, m, _) => {
                scan_match_uses_expr(c, matched, other);
                if let Some(m) = m {
                    scan_match_uses_expr(m, matched, other);
                }
            }
            Stmt::For { iter, body, exhausted, .. } => {
                scan_match_uses_expr(iter, matched, other);
                scan_match_uses_stmts(body, matched, other);
                if let Some(b) = exhausted {
                    scan_match_uses_stmts(b, matched, other);
                }
            }
            Stmt::While { cond, body, .. } => {
                scan_match_uses_expr(cond, matched, other);
                scan_match_uses_stmts(body, matched, other);
            }
            _ => {}
        }
    }
}

fn scan_match_uses_expr(expr: &Expr, matched: &mut BTreeSet<String>, other: &mut BTreeSet<String>) {
    match expr {
        Expr::Ident(name, _) => {
            other.insert(safe_ident(name));
        }
        Expr::Match { scrutinee, arms, .. } => {
            if let Expr::Ident(name, _) = scrutinee.as_ref() {
                matched.insert(safe_ident(name));
            } else {
                scan_match_uses_expr(scrutinee, matched, other);
            }
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_match_uses_expr(g, matched, other);
                }
                scan_match_uses_expr(&arm.body, matched, other);
            }
        }
        Expr::Catch(scrutinee, arms, _) => {
            scan_match_uses_expr(scrutinee, matched, other);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_match_uses_expr(g, matched, other);
                }
                scan_match_uses_expr(&arm.body, matched, other);
            }
        }
        Expr::Call { callee, args, .. } => {
            scan_match_uses_expr(callee, matched, other);
            for (_, _, a) in args {
                scan_match_uses_expr(a, matched, other);
            }
        }
        Expr::TryQ(e, _) | Expr::Paren(e, _) | Expr::Unary(_, e, _) | Expr::Field(e, _, _) | Expr::Is(e, _, _) => {
            scan_match_uses_expr(e, matched, other);
        }
        Expr::Binary(_, l, r, _) | Expr::Index(l, r, _) | Expr::Repeat(l, r, _) => {
            scan_match_uses_expr(l, matched, other);
            scan_match_uses_expr(r, matched, other);
        }
        Expr::Block(stmts, _)
        | Expr::Closure { body: stmts, .. }
        | Expr::Provide { body: stmts, .. }
        | Expr::SpecialBlock { body: stmts, .. } => {
            scan_match_uses_stmts(stmts, matched, other);
        }
        Expr::If { cond, then_body, else_body, .. } => {
            scan_match_uses_expr(cond, matched, other);
            scan_match_uses_stmts(then_body, matched, other);
            if let Some(el) = else_body {
                scan_match_uses_expr(el, matched, other);
            }
        }
        Expr::Tuple(elems, _) | Expr::Array(elems, _) | Expr::DotVariant { args: Some(elems), .. } => {
            for e in elems {
                scan_match_uses_expr(e, matched, other);
            }
        }
        Expr::StructLit { fields, base, .. } => {
            for (_, e) in fields {
                scan_match_uses_expr(e, matched, other);
            }
            if let Some(b) = base {
                scan_match_uses_expr(b, matched, other);
            }
        }
        Expr::Format(items, _, _) => {
            for (_, e) in items {
                scan_match_uses_expr(e, matched, other);
            }
        }
        _ => {}
    }
}
