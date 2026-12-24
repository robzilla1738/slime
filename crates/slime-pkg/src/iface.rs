//! Machine-readable Package Interface (`.slime.iface.json`) and §8 versioned Type Projections
//! generated directly from checked Slime HIR.

use std::fmt::Write as _;

use slime_hir::{HirModule, HirVariantKind};

use crate::manifest::TargetKind;

/// Schema version for `.slime.iface.json`.
pub const PACKAGE_IFACE_VERSION: u32 = 1;

/// Schema version for §8 read-only Type Projection descriptions.
pub const TYPE_PROJECTION_VERSION: u32 = 1;

/// Public function signature recorded in a [`PackageInterface`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfaceFn {
    /// Public function name.
    pub name: String,
    /// Ordered `(param_name, ty_text)` pairs.
    pub params: Vec<(String, String)>,
    /// Return type label.
    pub ret: String,
    /// Declared capability effects (`needs { ... }`).
    pub needs: Vec<String>,
    /// Whether marked `@no_alloc`.
    pub no_alloc: bool,
    /// Optional explicit `@export("...")` symbol.
    pub export_symbol: Option<String>,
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
        public_items: &std::collections::BTreeSet<String>,
    ) -> Self {
        let mut functions = Vec::new();
        let mut fn_ids: Vec<_> = hir.fns.keys().copied().collect();
        fn_ids.sort();
        for did in fn_ids {
            let f = &hir.fns[&did];
            if !f.vis.is_pub() || f.owner.is_some() {
                continue;
            }
            let params = f
                .params
                .iter()
                .map(|p| {
                    let t = p
                        .ty
                        .as_ref()
                        .map(format_hir_ty)
                        .unwrap_or_else(|| "inferred".to_owned());
                    (p.name.clone(), t)
                })
                .collect();
            let ret = f
                .ret
                .as_ref()
                .map(format_hir_ty)
                .unwrap_or_else(|| "()".to_owned());
            let mut needs = f.needs.clone();
            needs.sort();
            functions.push(IfaceFn {
                name: f.name.clone(),
                params,
                ret,
                needs,
                no_alloc: f.attrs.is_no_alloc,
                export_symbol: f
                    .attrs
                    .export
                    .as_ref()
                    .map(|opt| opt.clone().unwrap_or_else(|| f.name.clone())),
            });
        }

        let mut types = Vec::new();
        let mut s_ids: Vec<_> = hir.structs.keys().copied().collect();
        s_ids.sort();
        for did in s_ids {
            let s = &hir.structs[&did];
            if !public_items.contains(&s.name) {
                continue;
            }
            let layout_promise = if s.attrs.is_world {
                "world"
            } else if s.attrs.is_params {
                "params"
            } else if s.attrs.is_copy {
                "copy"
            } else {
                "value"
            };
            let fields = s
                .fields
                .iter()
                .filter(|fl| fl.vis.is_pub())
                .map(|fl| ProjectionField {
                    stable_id: format!("{name}.{}.{}", s.name, fl.name),
                    name: fl.name.clone(),
                    ty: format_hir_ty(&fl.ty),
                })
                .collect();
            types.push(TypeProjection {
                schema_version: TYPE_PROJECTION_VERSION,
                name: s.name.clone(),
                kind: "struct".to_owned(),
                layout_promise: layout_promise.to_owned(),
                fields,
                variants: Vec::new(),
            });
        }

        let mut e_ids: Vec<_> = hir.enums.keys().copied().collect();
        e_ids.sort();
        for did in e_ids {
            let e = &hir.enums[&did];
            if !public_items.contains(&e.name) {
                continue;
            }
            let variants = e
                .variants
                .iter()
                .map(|v| {
                    let payload = match &v.kind {
                        HirVariantKind::Unit => Vec::new(),
                        HirVariantKind::Tuple(ts) => ts.iter().map(format_hir_ty).collect(),
                        HirVariantKind::Struct(fs) => {
                            fs.iter().map(|f| format!("{}:{}", f.name, format_hir_ty(&f.ty))).collect()
                        }
                    };
                    ProjectionVariant {
                        name: v.name.clone(),
                        payload,
                    }
                })
                .collect();
            types.push(TypeProjection {
                schema_version: TYPE_PROJECTION_VERSION,
                name: e.name.clone(),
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
            let _ = write!(out, "{{\"name\":{},\"params\":[", json_str(&f.name));
            for (j, (pn, pt)) in f.params.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let _ = write!(
                    out,
                    "{{\"name\":{},\"ty\":{}}}",
                    json_str(pn),
                    json_str(pt)
                );
            }
            let _ = write!(out, "],\"ret\":{},\"needs\":[", json_str(&f.ret));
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
                "],\"no_alloc\":{},\"export_symbol\":{}}}",
                if f.no_alloc { "true" } else { "false" },
                exp
            );
        }
        out.push_str("],\"types\":[");
        for (i, t) in self.types.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"schema_version\":{},\"name\":{},\"kind\":{},\"layout_promise\":{},\"fields\":[",
                t.schema_version,
                json_str(&t.name),
                json_str(&t.kind),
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

fn format_hir_ty(ty: &slime_hir::HirType) -> String {
    match &ty.kind {
        slime_hir::HirTypeKind::Named { name, args, .. } => {
            if args.is_empty() {
                name.clone()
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
        _ => "inferred".to_owned(),
    }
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
