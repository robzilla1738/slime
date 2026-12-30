//! Machine-readable Package Interface (`.slime.iface.json`) and §8 versioned Type Projections
//! generated directly from checked Slime HIR.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_hir::{HirGenericParam, HirModule, HirTypeKind, HirVariantKind};
use slime_mir::semantics::{
    ContractVisibility, Fact, FactOrigin, FunctionContract, TargetFact,
};
use slime_syntax::ast::ParamMode;

use crate::{PackageGraph, TargetKind};

/// Schema version for `.slime.iface.json`.
pub const PACKAGE_IFACE_VERSION: u32 = 1;

/// Schema version for §8 read-only Type Projection descriptions.
pub const TYPE_PROJECTION_VERSION: u32 = 1;

/// Public function signature recorded in a [`PackageInterface`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfaceFn {
    /// Public function name.
    pub name: String,
    /// Generic parameters including operation constraints.
    pub generics: String,
    /// Error payload of a Result return type.
    pub failure: Option<String>,
    /// Ordered `(param_name, ty_text)` pairs.
    pub params: Vec<(String, String)>,
    /// Return type label.
    pub ret: String,
    /// Compact bitmask of parameters borrowed (shared) by the return value.
    pub return_loan_mask: u64,
    /// Compact bitmask of parameters borrowed exclusively (`mut`) by the return value.
    pub return_loan_mut_mask: u64,
    /// Names of parameters referenced by the return-loan mask in declaration order.
    pub return_from: Vec<String>,
    /// Declared capability effects (`needs { ... }`).
    pub needs: Vec<String>,
    /// Whether marked `@no_alloc`.
    pub no_alloc: bool,
    /// Optional explicit `@export("...")` symbol.
    pub export_symbol: Option<String>,
    /// Versioned canonical semantic contract summary for this function.
    pub contract: FunctionContract,
}

/// Public field metadata inside a [`TypeProjection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionField {
    /// Stable public field identity (`"<Type>.<field>"`).
    pub stable_id: String,
    /// Field name.
    pub name: String,
    /// Logical type description (physical offsets remain private unless ABI-promised).
    pub ty: String,
}

/// Public enum variant metadata inside a [`TypeProjection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionVariant {
    /// Variant name.
    pub name: String,
    /// Variant payload type descriptions.
    pub payload: Vec<String>,
}

/// Versioned, read-only type schema description (§8 Type Projections).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeProjection {
    /// Schema version (always [`TYPE_PROJECTION_VERSION`]).
    pub schema_version: u32,
    /// Type name.
    pub name: String,
    /// Generic parameters including operation constraints.
    pub generics: String,
    /// `"struct"` or `"enum"`.
    pub kind: String,
    /// Layout promise (`"copy"`, `"world"`, `"params"`, or `"value"`).
    pub layout_promise: String,
    /// Struct fields (empty for enums).
    pub fields: Vec<ProjectionField>,
    /// Enum variants (empty for structs).
    pub variants: Vec<ProjectionVariant>,
}

/// Complete machine-readable package interface (`.slime.iface.json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageInterface {
    /// Interface format version (always [`PACKAGE_IFACE_VERSION`]).
    pub iface_version: u32,
    /// Package name.
    pub name: String,
    /// Package version.
    pub version: String,
    /// Supported target labels (`["native", "web"]`).
    pub targets: Vec<String>,
    /// Publicly exported functions.
    pub functions: Vec<IfaceFn>,
    /// Versioned public type projections.
    pub types: Vec<TypeProjection>,
}

impl PackageInterface {
    /// Extracts a [`PackageInterface`] from a checked [`HirModule`] and the set of public item names.
    pub fn from_hir(
        name: &str,
        version: &str,
        targets: &[TargetKind],
        hir: &HirModule,
        public_items: &BTreeSet<String>,
    ) -> Self {
        let public = public_items.iter().map(|name| (name.clone(), vec![name.clone()])).collect();
        let contracts = slime_check::infer_hir_contracts(hir);
        let target_labels: Vec<String> = targets.iter().map(|t| t.as_str().to_owned()).collect();
        Self::project(
            name,
            version,
            targets,
            hir,
            &public,
            &str::to_owned,
            &contracts,
            &target_labels,
            None,
        )
    }

    /// Project every package from the same checked graph. A type declared by another
    /// package keeps its canonical qualifier even when it was imported under an alias.
    pub(crate) fn from_graph(
        graph: &PackageGraph,
        hir: &HirModule,
        check: &slime_check::CheckResult,
        package_files: &BTreeMap<String, BTreeSet<slime_diagnostics::FileId>>,
    ) -> BTreeMap<String, Self> {
        let mut names = BTreeMap::new();
        for pkg in graph.packages.values() {
            for item in pkg.public_items.iter().chain(&pkg.private_items) {
                names.insert(graph.symbol(&pkg.name, item), (&pkg.name, item));
            }
        }
        let contracts = slime_check::infer_hir_contracts_with_check(hir, check);
        let mut interfaces = BTreeMap::new();
        for pkg in graph.packages.values() {
            let mut visible_files = BTreeSet::new();
            let mut stack = vec![pkg.name.clone()];
            let mut seen_pkgs = BTreeSet::new();
            while let Some(cur) = stack.pop() {
                if !seen_pkgs.insert(cur.clone()) {
                    continue;
                }
                if let Some(files) = package_files.get(&cur) {
                    visible_files.extend(files.iter().map(|f| f.0));
                }
                if let Some(resolved) = graph.packages.get(&cur) {
                    stack.extend(resolved.deps.values().cloned());
                }
            }
            let display = |symbol: &str| match names.get(symbol) {
                Some((owner, item)) if *owner == &pkg.name => (*item).clone(),
                Some((owner, item)) => format!("{owner}.{item}"),
                None => symbol.to_owned(),
            };
            // A definition can have several public paths through re-exports.
            // Retain the original package identity in signature types.
            let mut public = BTreeMap::<_, Vec<_>>::new();
            for (path, symbol) in &pkg.public_symbols {
                public.entry(symbol.clone()).or_default().push(path.clone());
            }
            // Target availability reflects the package's declared target table
            // (defaulting to native and web when unrestricted), so portable functions
            // remain target-invariant across builds.
            let target_labels: Vec<String> = pkg
                .manifest
                .package
                .as_ref()
                .map(|meta| meta.targets.iter().map(|t| t.as_str().to_owned()).collect())
                .filter(|targets: &Vec<String>| !targets.is_empty())
                .unwrap_or_else(|| vec!["native".to_owned(), "web".to_owned()]);
            let interface = Self::project(
                &pkg.name,
                &pkg.version,
                &[graph.target],
                hir,
                &public,
                &display,
                &contracts,
                &target_labels,
                Some(&visible_files),
            );
            interfaces.insert(pkg.name.clone(), interface);
        }
        interfaces
    }

    #[allow(clippy::too_many_arguments)]
    fn project(
        name: &str,
        version: &str,
        targets: &[TargetKind],
        hir: &HirModule,
        public_items: &BTreeMap<String, Vec<String>>,
        display: &dyn Fn(&str) -> String,
        contracts: &BTreeMap<slime_hir::DefId, FunctionContract>,
        target_labels: &[String],
        visible_files: Option<&BTreeSet<u32>>,
    ) -> Self {
        let format_hir_ty = |ty: &slime_hir::HirType| type_label(ty, display);

        let mut functions = Vec::new();
        let mut fn_ids: Vec<_> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        let public_names = |symbol: &str| public_items.get(symbol).into_iter().flatten();
        for (f, owner, path, def_id) in fn_ids.into_iter().flat_map(|did| {
            let f = &hir.fns[&did];
            let owner = f.owner.or(f.trait_id).and_then(|id| hir.def(id));
            let item = owner.map_or(f.name.as_str(), |def| def.name.as_str());
            public_names(item).map(move |path| (f, owner, path, did))
        }) {
            if !f.vis.is_pub() && f.trait_id.is_none() {
                continue;
            }
            let name = match (owner, f.trait_id.and_then(|id| hir.def(id))) {
                (Some(_), Some(tr)) if f.owner.is_some() => {
                    format!(
                        "{} as {}.{}",
                        path,
                        display(&tr.name),
                        display(&f.name)
                    )
                }
                (Some(_), _) => format!("{path}.{}", display(&f.name)),
                _ => path.clone(),
            };
            let params = f
                .params
                .iter()
                .map(|p| {
                    let t =
                        p.ty.as_ref()
                            .map(format_hir_ty)
                            .unwrap_or_else(|| "inferred".to_owned());
                    (p.name.clone(), format!("{}{t}", mode_prefix(p.mode)))
                })
                .collect();
            let ret = f
                .ret
                .as_ref()
                .map(format_hir_ty)
                .unwrap_or_else(|| "()".to_owned());
            let loan_info = slime_check::infer_fn_return_loans(hir, f);
            let return_from = loan_info
                .param_names(&f.params)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let mut needs = f.needs.clone();
            needs.sort();
            let source_span = slime_mir::Span::new(f.span.file.0, f.span.start, f.span.end);
            let mut contract = contracts.get(&def_id).cloned().unwrap_or_else(|| {
                FunctionContract::new(
                    name.clone(),
                    ContractVisibility::Public,
                    source_span,
                )
            });
            contract.function = name.clone();
            contract.visibility = ContractVisibility::Public;
            if let Some(files) = visible_files {
                contract
                    .type_transfer
                    .retain(|fact| files.contains(&fact.span.file));
                for fact in &mut contract.type_transfer {
                    fact.value.name = display(&fact.value.name);
                }
                for fact in &mut contract.transfer_obligations {
                    fact.value.detail = demangle_words(&fact.value.detail, display);
                }
            }
            contract.target_availability = ["native", "web"]
                .iter()
                .map(|target| {
                    Fact::proven(
                        TargetFact {
                            target: (*target).to_owned(),
                            available: target_labels.iter().any(|label| label == target),
                        },
                        source_span,
                        FactOrigin::Declared,
                    )
                })
                .collect();
            contract.canonicalize();
            functions.push(IfaceFn {
                name,
                generics: format_generics(&f.generics),
                failure: f.ret.as_ref().and_then(|ty| match &ty.kind {
                    HirTypeKind::Named { name, args, .. }
                        if name == "Result" && args.len() == 2 =>
                    {
                        Some(format_hir_ty(&args[1]))
                    }
                    _ => None,
                }),
                params,
                ret,
                return_loan_mask: loan_info.shared_mask,
                return_loan_mut_mask: loan_info.mut_mask,
                return_from,
                needs,
                no_alloc: f.attrs.is_no_alloc,
                export_symbol: f
                    .attrs
                    .export
                    .as_ref()
                    .map(|opt| opt.clone().unwrap_or_else(|| display(&f.name))),
                contract,
            });
        }

        let mut types = Vec::new();
        let mut s_ids: Vec<_> = hir.structs.keys().copied().collect();
        s_ids.sort();
        for (s, path) in s_ids.into_iter().flat_map(|did| {
            let s = &hir.structs[&did];
            public_names(&s.name).map(move |path| (s, path))
        }) {
            let layout_promise = if s.attrs.is_world {
                "world"
            } else if s.attrs.is_params {
                "params"
            } else if s.attrs.is_copy {
                "copy"
            } else {
                "value"
            };
            let struct_name = path.clone();
            let fields = s
                .fields
                .iter()
                .filter(|fl| fl.vis.is_pub())
                .map(|fl| ProjectionField {
                    stable_id: format!("{name}.{struct_name}.{}", fl.name),
                    name: fl.name.clone(),
                    ty: format_hir_ty(&fl.ty),
                })
                .collect();
            types.push(TypeProjection {
                schema_version: TYPE_PROJECTION_VERSION,
                name: struct_name,
                generics: format_generics(&s.generics),
                kind: "struct".to_owned(),
                layout_promise: layout_promise.to_owned(),
                fields,
                variants: Vec::new(),
            });
        }

        let mut e_ids: Vec<_> = hir.enums.keys().copied().collect();
        e_ids.sort();
        for (e, path) in e_ids.into_iter().flat_map(|did| {
            let e = &hir.enums[&did];
            public_names(&e.name).map(move |path| (e, path))
        }) {
            let variants = e
                .variants
                .iter()
                .map(|v| {
                    let payload = match &v.kind {
                        HirVariantKind::Unit => Vec::new(),
                        HirVariantKind::Tuple(ts) => ts.iter().map(format_hir_ty).collect(),
                        HirVariantKind::Struct(fs) => fs
                            .iter()
                            .map(|f| format!("{}:{}", f.name, format_hir_ty(&f.ty)))
                            .collect(),
                    };
                    ProjectionVariant {
                        name: v.name.clone(),
                        payload,
                    }
                })
                .collect();
            types.push(TypeProjection {
                schema_version: TYPE_PROJECTION_VERSION,
                name: path.clone(),
                generics: format_generics(&e.generics),
                kind: "enum".to_owned(),
                layout_promise: if e.attrs.is_copy { "copy" } else { "value" }.to_owned(),
                fields: Vec::new(),
                variants,
            });
        }

        Self {
            iface_version: PACKAGE_IFACE_VERSION,
            name: name.to_owned(),
            version: version.to_owned(),
            targets: targets.iter().map(|t| t.as_str().to_owned()).collect(),
            functions,
            types,
        }
    }

    /// Serializes this package interface and its §8 type projections as strict RFC 8259 JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        let _ = write!(out, "\"iface_version\":{},", self.iface_version);
        let _ = write!(out, "\"name\":{},", json_str(&self.name));
        let _ = write!(out, "\"version\":{},", json_str(&self.version));
        out.push_str("\"targets\":[");
        for (i, t) in self.targets.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&json_str(t));
        }
        out.push_str("],\"functions\":[");
        for (i, f) in self.functions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let failure = f
                .failure
                .as_deref()
                .map(json_str)
                .unwrap_or_else(|| "null".into());
            let _ = write!(
                out,
                "{{\"name\":{},\"generics\":{},\"failure\":{failure},\"params\":[",
                json_str(&f.name),
                json_str(&f.generics)
            );
            for (j, (pn, pt)) in f.params.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{{\"name\":{},\"ty\":{}}}", json_str(pn), json_str(pt));
            }
            let _ = write!(
                out,
                "],\"ret\":{},\"return_loan_mask\":{},\"return_loan_mut_mask\":{},\"return_from\":[",
                json_str(&f.ret),
                f.return_loan_mask,
                f.return_loan_mut_mask
            );
            for (j, src) in f.return_from.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&json_str(src));
            }
            out.push_str("],\"needs\":[");
            for (j, cap) in f.needs.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&json_str(cap));
            }
            let exp = match &f.export_symbol {
                Some(s) => json_str(s),
                None => "null".to_owned(),
            };
            let _ = write!(
                out,
                "],\"no_alloc\":{},\"export_symbol\":{}",
                if f.no_alloc { "true" } else { "false" },
                exp
            );
            out.push_str(",\"semantic_contract\":");
            out.push_str(&f.contract.canonical_json());
            out.push('}');
        }
        out.push_str("],\"types\":[");
        for (i, t) in self.types.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"schema_version\":{},\"name\":{},\"kind\":{},\"generics\":{},\"layout_promise\":{},\"fields\":[",
                t.schema_version,
                json_str(&t.name),
                json_str(&t.kind),
                json_str(&t.generics),
                json_str(&t.layout_promise)
            );
            for (j, fl) in t.fields.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(
                    out,
                    "{{\"stable_id\":{},\"name\":{},\"ty\":{}}}",
                    json_str(&fl.stable_id),
                    json_str(&fl.name),
                    json_str(&fl.ty)
                );
            }
            out.push_str("],\"variants\":[");
            for (j, v) in t.variants.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{{\"name\":{},\"payload\":[", json_str(&v.name));
                for (k, p) in v.payload.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    out.push_str(&json_str(p));
                }
                out.push_str("]}");
            }
            out.push_str("]}");
        }
        out.push_str("]}");
        out
    }
}

fn mode_prefix(mode: ParamMode) -> &'static str {
    match mode {
        ParamMode::Read => "",
        ParamMode::Mut => "mut ",
        ParamMode::Take => "take ",
    }
}

pub(crate) fn format_generics(params: &[HirGenericParam]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let names: Vec<_> = params
        .iter()
        .map(|p| {
            if p.bounds.is_empty() {
                return p.name.clone();
            }
            let mut bounds = p.bounds.clone();
            bounds.sort();
            format!("{}: {}", p.name, bounds.join(" + "))
        })
        .collect();
    format!("<{}>", names.join(", "))
}

pub(crate) fn format_hir_ty(ty: &slime_hir::HirType) -> String {
    type_label(ty, &str::to_owned)
}

fn type_label(ty: &slime_hir::HirType, display: &dyn Fn(&str) -> String) -> String {
    let format_hir_ty = |ty: &slime_hir::HirType| type_label(ty, display);
    match &ty.kind {
        slime_hir::HirTypeKind::Named { name, res, args } => {
            if matches!(
                res,
                slime_hir::Resolution::Builtin(
                    slime_hir::BuiltinSym::View | slime_hir::BuiltinSym::MutView
                )
            ) && args.len() == 1
            {
                return format!("{name} {}", format_hir_ty(&args[0]));
            }
            let name = display(name);
            if args.is_empty() {
                name
            } else {
                let inner: Vec<String> = args.iter().map(format_hir_ty).collect();
                format!("{name}<{}>", inner.join(", "))
            }
        }
        slime_hir::HirTypeKind::Tuple(ts) if ts.is_empty() => "()".to_owned(),
        slime_hir::HirTypeKind::Tuple(ts) => {
            let inner: Vec<String> = ts.iter().map(format_hir_ty).collect();
            format!("({})", inner.join(", "))
        }
        slime_hir::HirTypeKind::Array { elem, len } => {
            format!("[{}; {}]", format_hir_ty(elem), len.unwrap_or(0))
        }
        slime_hir::HirTypeKind::Slice(elem) => format!("[{}]", format_hir_ty(elem)),
        HirTypeKind::Fn { params, ret, needs } => {
            let args: Vec<_> = params
                .iter()
                .map(|(mode, ty)| format!("{}{}", mode_prefix(*mode), format_hir_ty(ty)))
                .collect();
            let mut effects = needs.clone();
            effects.sort();
            format!(
                "fn({}) -> {} uses {{{}}}",
                args.join(", "),
                format_hir_ty(ret),
                effects.join(", ")
            )
        }
        HirTypeKind::Infer | HirTypeKind::Error => "inferred".to_owned(),
    }
}

fn demangle_words(text: &str, display: &dyn Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_' {
            let start = idx;
            while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
                idx += 1;
            }
            let word = &text[start..idx];
            if word.starts_with("__pkg_") {
                out.push_str(&display(word));
            } else {
                out.push_str(word);
            }
        } else {
            let ch = text[idx..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
