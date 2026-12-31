//! Lowers checked Slime HIR into [`slime_interop::ExportModule`] for TS/WASM & C ABI emission.

use std::collections::{HashMap, HashSet};

use slime_check::CheckResult;
use slime_diagnostics::{Diagnostic, Span};
use slime_hir::{
    BuiltinSym, DefId, HirModule, HirType, HirTypeKind, HirVariantKind, Resolution,
};
use slime_interop::{
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, BudgetDecl, EnumId,
    ExportModule, StructId,
};
use slime_syntax::ast::{ParamMode, Visibility};

enum ExportScope {
    ExplicitOnly,
    PublicFallback,
}

/// Lowers `@export` functions (or all `pub` non-`@gpu` functions if none carry `@export`),
/// their transitively referenced structs/enums, and module `@!budget(...)` constraints into
/// a validated [`ExportModule`].
pub fn lower_to_interop(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<ExportModule, Vec<Diagnostic>> {
    lower_abi(name, hir, None, ExportScope::PublicFallback, check.pointer_width)
}

/// Lowers only explicitly `@export`-annotated functions (plus their transitively referenced
/// types and module `@!budget(...)` constraints), leaving ordinary `pub` Slime items free
/// to use non-C-ABI types such as `Vec`.
pub fn lower_exports_to_interop(
    name: &str,
    hir: &HirModule,
    check: &CheckResult,
) -> Result<ExportModule, Vec<Diagnostic>> {
    lower_abi(name, hir, None, ExportScope::ExplicitOnly, check.pointer_width)
}

/// Project one named type through the same ABI lowerer, including private types
/// which are not reachable from any exported function.
pub fn inspect_type(name: &str, hir: &HirModule, item: DefId) -> Result<ExportModule, Vec<Diagnostic>> {
    lower_abi(name, hir, Some(item), ExportScope::PublicFallback, slime_check::PointerWidth::W64)
}

fn lower_abi(
    name: &str,
    hir: &HirModule,
    item: Option<DefId>,
    scope: ExportScope,
    pointer_width: slime_check::PointerWidth,
) -> Result<ExportModule, Vec<Diagnostic>> {
    let mut lower = InteropLowerer {
        hir,
        module: ExportModule::new(name),
        struct_map: HashMap::new(),
        enum_map: HashMap::new(),
        diagnostics: Vec::new(),
        visiting: HashSet::new(),
    };

    if let Some(id) = item {
        let Some(def) = hir.def(id) else {
            return Err(vec![Diagnostic::error("unknown type")]);
        };
        if lower.lower_nominal(id, def.span).is_none() {
            return Err(vec![Diagnostic::error("expected a record or enum")]);
        }
    }

    // Map module-level @budget(...) declarations.
    let mut budget = BudgetDecl::default();
    for b in &hir.attrs.budgets {
        match b.metric.as_str() {
            "binary_kb" => budget.max_binary_kb = Some(b.limit),
            "wasm_gz_kb" | "gzip_kb" => budget.max_gzip_kb = Some(b.limit),
            "code_kb" => budget.max_code_kb = Some(b.limit),
            _ => {}
        }
    }
    lower.module.budget = budget;

    let target_ctx = hir.target_context.clone().unwrap_or_else(|| {
        slime_syntax::targets::TargetContext::for_pointer_width(matches!(
            pointer_width,
            slime_check::PointerWidth::W32
        ))
    });
    // Select `@export` functions, falling back to `pub` non-`@gpu` functions.
    let mut fn_ids: Vec<DefId> = hir.fns.keys().copied().collect();
    fn_ids.sort();
    fn_ids.retain(|id| {
        match hir.fns.get(id).and_then(|f| {
            f.attrs
                .when_cond
                .as_ref()
                .map(|c| (c, f.span.file))
        }) {
            Some((c, file)) => {
                let ctx = hir.target_context_for_file(file).unwrap_or(&target_ctx);
                c.eval(ctx)
            }
            None => true,
        }
    });
    let has_explicit_exports = fn_ids.iter().any(|id| {
        hir.fns
            .get(id)
            .is_some_and(|f| f.attrs.export.is_some() && f.attrs.gpu_stage.is_none())
    });

    for fid in fn_ids.into_iter().filter(|_| item.is_none()) {
        let Some(f) = hir.fns.get(&fid) else {
            continue;
        };
        if f.attrs.gpu_stage.is_some()
            || f.owner.is_some()
            || f.builtin_owner.is_some()
            || f.trait_id.is_some()
        {
            continue;
        }
        let from_std = hir.def(fid).is_some_and(|d| d.from_std);
        let selected = match scope {
            ExportScope::ExplicitOnly => f.attrs.export.is_some(),
            ExportScope::PublicFallback if has_explicit_exports => f.attrs.export.is_some(),
            ExportScope::PublicFallback => !from_std && matches!(f.vis, Visibility::Public(_)),
        };
        if !selected || !f.generics.is_empty() {
            continue;
        }

        let export_symbol = match &f.attrs.export {
            Some(Some(sym)) => sym.clone(),
            _ => f.name.clone(),
        };
        lower.module.c_name_spans.insert(("C/C++ reserved export symbol", export_symbol.clone()), f.span);
        lower.module.c_name_spans.insert(("C/C++ emitted identifier", export_symbol.clone()), f.span);

        let mut params = Vec::new();
        for p in &f.params {
            let Some(ref hty) = p.ty else {
                continue;
            };
            let is_mut = p.mode == ParamMode::Mut;
            let ty = lower.lower_type(hty, is_mut, p.span);
            params.push(AbiParam {
                name: p.name.clone(),
                ty,
            });
            lower.module.c_name_spans.insert(("C/C++ reserved parameter", p.name.clone()), p.span);
        }
        let ret = f
            .ret
            .as_ref()
            .map(|r| lower.lower_type(r, false, r.span))
            .unwrap_or(AbiType::Void);

        lower.module.add_function(AbiFunc {
            name: f.name.clone(),
            export_symbol,
            params,
            ret,
            no_alloc: f.attrs.is_no_alloc,
            doc: None,
        });
    }

    if !lower.diagnostics.is_empty() {
        return Err(lower.diagnostics);
    }

    if let Err(err) = lower.module.validate() {
        return Err(vec![Diagnostic::error(format!(
            "invalid interop ABI module `{name}`: {err}"
        ))
        .with_code("E0610")]);
    }

    Ok(lower.module)
}

struct InteropLowerer<'a> {
    hir: &'a HirModule,
    module: ExportModule,
    struct_map: HashMap<DefId, StructId>,
    enum_map: HashMap<DefId, EnumId>,
    diagnostics: Vec<Diagnostic>,
    visiting: HashSet<DefId>,
}

impl<'a> InteropLowerer<'a> {
    fn lower_type(&mut self, hty: &HirType, is_mut_param: bool, span: Span) -> AbiType {
        match &hty.kind {
            HirTypeKind::Named { res, args, name } => match res {
                Resolution::Builtin(b) => match b {
                    BuiltinSym::Bool => AbiType::Bool,
                    BuiltinSym::I8 => AbiType::I8,
                    BuiltinSym::U8 => AbiType::U8,
                    BuiltinSym::I16 => AbiType::I16,
                    BuiltinSym::U16 => AbiType::U16,
                    BuiltinSym::I32 => AbiType::I32,
                    BuiltinSym::U32 => AbiType::U32,
                    BuiltinSym::I64 => AbiType::I64,
                    BuiltinSym::U64 => AbiType::U64,
                    BuiltinSym::Isize => AbiType::Isize,
                    BuiltinSym::Usize => AbiType::Usize,
                    BuiltinSym::F32 => AbiType::F32,
                    BuiltinSym::F64 => AbiType::F64,
                    BuiltinSym::Str => AbiType::Str,
                    BuiltinSym::Vec2f => AbiType::Vec2,
                    BuiltinSym::Vec3f => AbiType::Vec3,
                    BuiltinSym::Vec4f => AbiType::Vec4,
                    BuiltinSym::Mat4 => AbiType::Mat4,
                    BuiltinSym::Option => {
                        let inner = args
                            .first()
                            .map(|t| self.lower_type(t, false, t.span))
                            .unwrap_or(AbiType::Void);
                        AbiType::Option(Box::new(inner))
                    }
                    BuiltinSym::Result => {
                        let ok = args
                            .first()
                            .map(|t| self.lower_type(t, false, t.span))
                            .unwrap_or(AbiType::Void);
                        let err = args
                            .get(1)
                            .map(|t| self.lower_type(t, false, t.span))
                            .unwrap_or(AbiType::I32);
                        AbiType::Result {
                            ok: Box::new(ok),
                            err: Box::new(err),
                        }
                    }
                    BuiltinSym::Secret => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "type `{name}` cannot cross the public ABI boundary"
                            ))
                            .with_code("E0611")
                            .with_primary(
                                span,
                                "secret material must stay internal and cannot be exported across C/Wasm boundaries",
                            ),
                        );
                        AbiType::Void
                    }
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "type `{name}` is not directly ABI-exportable"
                            ))
                            .with_code("E0611")
                            .with_primary(span, "unsupported ABI type"),
                        );
                        AbiType::Void
                    }
                },
                Resolution::Def(def_id) => {
                    if let Some(alias) = self.hir.type_aliases.get(def_id) {
                        if let Some(ref target) = alias.target {
                            return self.lower_type(target, is_mut_param, span);
                        }
                    }
                    if let Some(ty) = self.lower_nominal(*def_id, span) {
                        return ty;
                    }
                    self.diagnostics.push(
                        Diagnostic::error(format!("cannot export unresolved type `{name}`"))
                            .with_code("E0611")
                            .with_primary(span, "not an ABI type"),
                    );
                    AbiType::Void
                }
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("unsupported type `{name}` at ABI boundary"))
                            .with_code("E0611")
                            .with_primary(span, "unsupported ABI type"),
                    );
                    AbiType::Void
                }
            },
            HirTypeKind::Tuple(elems) if elems.is_empty() => AbiType::Void,
            HirTypeKind::Tuple(elems) => AbiType::Tuple(
                elems
                    .iter()
                    .map(|e| self.lower_type(e, false, e.span))
                    .collect(),
            ),
            HirTypeKind::Slice(elem) => AbiType::Slice {
                elem: Box::new(self.lower_type(elem, false, elem.span)),
                mutable: is_mut_param,
            },
            HirTypeKind::Array { elem, len } => AbiType::Array(
                Box::new(self.lower_type(elem, false, elem.span)),
                len.unwrap_or_default(),
            ),
            _ => {
                self.diagnostics.push(
                    Diagnostic::error("closures and inferred types cannot cross the ABI boundary")
                        .with_code("E0611")
                        .with_primary(span, "unsupported ABI type"),
                );
                AbiType::Void
            }
        }
    }

    // ABI identifiers are keyed by declaration, so even phantom arguments
    // would conflate distinct concrete types at the public boundary.
    fn lower_nominal(&mut self, id: DefId, span: Span) -> Option<AbiType> {
        let (kind, name) = if let Some(record) = self.hir.structs.get(&id) {
            if record.generics.is_empty() {
                return Some(self.ensure_struct_or_handle(id));
            }
            ("struct", &record.name)
        } else {
            let decl = self.hir.enums.get(&id)?;
            if decl.generics.is_empty() {
                return Some(AbiType::Enum(self.ensure_enum(id)));
            }
            ("enum", &decl.name)
        };
        self.diagnostics.push(
            Diagnostic::error(format!("generic {kind} `{name}` has no stable ABI name"))
                .with_code("E0611")
                .with_primary(span, "export a non-generic type with explicit field types"),
        );
        Some(AbiType::Void)
    }

    fn ensure_struct_or_handle(&mut self, def_id: DefId) -> AbiType {
        if let Some(&id) = self.struct_map.get(&def_id) {
            return AbiType::Struct(id);
        }
        let sdef = self.hir.structs[&def_id].clone();
        // Structs marked `@world` or owning tables or columns cross the ABI boundary as
        // opaque owned handles with an explicit destructor symbol (spec §05).
        let opaque_owner = sdef.attrs.is_world
            || sdef.fields.iter().any(|f| {
                matches!(
                    &f.ty.kind,
                    HirTypeKind::Named {
                        res: Resolution::Builtin(BuiltinSym::Table | BuiltinSym::Columns),
                        args, ..
                    } if args.len() == 1
                )
            });
        if opaque_owner {
            let name = sdef.name.clone();
            if let Some(pos) = self.module.handles.iter().position(|h| h.name == name) {
                return AbiType::Handle(slime_interop::HandleId(pos));
            }
            let c_name = slime_interop::c_symbol_name(&name).into_owned();
            let hid = self.module.add_handle(slime_interop::OpaqueHandle {
                destroy_symbol: format!("slime_{}_destroy", c_name.to_lowercase()),
                name,
                doc: None,
            });
            let handle = &self.module.handles[hid.0];
            self.module.c_name_spans.insert(("C/C++ reserved handle", c_name.clone()), sdef.span);
            self.module.c_name_spans.insert(("C/C++ reserved destructor", handle.destroy_symbol.clone()), sdef.span);
            self.module.c_name_spans.insert(("C/C++ emitted identifier", c_name), sdef.span);
            self.module.c_name_spans.insert(("C/C++ emitted identifier", handle.destroy_symbol.clone()), sdef.span);
            return AbiType::Handle(hid);
        }
        // Reserve a slot to handle mutual lookup cleanly (cycles rejected by check/validate).
        let placeholder = self.module.add_struct(AbiStruct {
            name: sdef.name.clone(),
            fields: Vec::new(),
            doc: None,
        });
        self.struct_map.insert(def_id, placeholder);
        let c_name = slime_interop::c_symbol_name(&sdef.name).into_owned();
        self.module.c_name_spans.insert(("C/C++ reserved type", c_name.clone()), sdef.span);
        self.module.c_name_spans.insert(("C/C++ emitted identifier", c_name), sdef.span);
        self.visiting.insert(def_id);
        let mut fields = Vec::new();
        for f in &sdef.fields {
            self.module.c_name_spans.insert(("C/C++ reserved field", f.name.clone()), f.span);
            let ty = self.lower_type(&f.ty, false, f.span);
            fields.push(AbiField {
                name: f.name.clone(),
                ty,
                doc: None,
            });
        }
        self.visiting.remove(&def_id);
        self.module.structs[placeholder.0].fields = fields;
        AbiType::Struct(placeholder)
    }

    fn ensure_enum(&mut self, def_id: DefId) -> EnumId {
        if let Some(&id) = self.enum_map.get(&def_id) {
            return id;
        }
        let edef = self.hir.enums[&def_id].clone();
        let placeholder = self.module.add_enum(AbiEnum {
            name: edef.name.clone(),
            variants: Vec::new(),
            doc: None,
        });
        self.enum_map.insert(def_id, placeholder);
        let e_c_name = slime_interop::c_symbol_name(&edef.name).into_owned();
        self.module.c_name_spans.insert(("C/C++ reserved enum", e_c_name.clone()), edef.span);
        self.module.c_name_spans.insert(("C/C++ emitted identifier", e_c_name.clone()), edef.span);
        let mut variants = Vec::new();
        for (idx, v) in edef.variants.iter().enumerate() {
            let c_name = if matches!(&v.kind, HirVariantKind::Unit) {
                format!("{e_c_name}_{}", v.name)
            } else {
                v.name.clone()
            };
            self.module.c_name_spans.insert(("C/C++ reserved variant", c_name), v.span);
            self.module.c_name_spans.insert(("C/C++ emitted identifier", format!("{e_c_name}_{}", v.name)), v.span);
            let payload = match &v.kind {
                HirVariantKind::Unit => None,
                HirVariantKind::Tuple(ts) if ts.len() == 1 => {
                    Some(self.lower_type(&ts[0], false, ts[0].span))
                }
                HirVariantKind::Tuple(ts) => Some(AbiType::Tuple(
                    ts.iter()
                        .map(|t| self.lower_type(t, false, t.span))
                        .collect(),
                )),
                HirVariantKind::Struct(fs) => Some(AbiType::Tuple(
                    fs.iter()
                        .map(|f| self.lower_type(&f.ty, false, f.span))
                        .collect(),
                )),
            };
            variants.push(AbiEnumVariant {
                name: v.name.clone(),
                payload,
                tag: idx as i32,
            });
        }
        self.module.enums[placeholder.0].variants = variants;
        placeholder
    }
}
