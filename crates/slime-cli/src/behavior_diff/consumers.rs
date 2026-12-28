//! Static consumers in the two compiled package graphs. A caller's source
//! owner comes from HIR, never from a guessed path or a mangled symbol.
use super::{
    impact::{location, parameters},
    object, text, Json, Module, Type,
};
use slime_diagnostics::{FileId, SourceMap};
use slime_mir::{no_alloc::callees_of, types::StructId, Span};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Default)]
pub(super) struct Context {
    pub files: SourceMap,
    pub gpu: Option<slime_gpu::GpuModule>,
    owners: BTreeMap<FileId, String>,
    packages: Vec<Json>,
}

impl Context {
    pub fn bind(&mut self, pkg: &slime_pkg::CompiledPackage) {
        let mut roots = BTreeMap::new();
        for p in pkg.graph.packages.values() {
            roots.insert(&p.root, &p.name);
            self.packages.push(object([
                ("name", text(&p.name)),
                ("version", text(&p.version)),
                ("sha256", text(&p.sha256)),
            ]));
        }
        for (&id, root) in &pkg.hir.source_roots {
            if let Some(name) = roots.get(root) {
                self.owners.insert(id, name.to_string());
            }
        }
    }

    fn owner(&self, span: Span) -> Option<&str> {
        if span.is_synthetic() {
            return None;
        }
        self.owners.get(&FileId(span.file)).map(String::as_str)
    }

    pub fn consumers(&self, module: &Module, changed: &BTreeSet<&str>) -> Json {
        if self.packages.is_empty() {
            return object([("state", text("unknown")), ("reason", text("single file"))]);
        }
        let mut calls = Vec::new();
        let mut users = Vec::new();
        let mut unresolved = 0;
        for function in &module.functions {
            let Some(caller) = self.owner(function.span) else {
                unresolved += 1;
                continue;
            };
            let (direct, indirect) = callees_of(function);
            unresolved += indirect.len();
            for (id, span) in direct {
                let target = &module.functions[id.index()];
                let Some(provider) = self.owner(target.span) else {
                    unresolved += 1;
                    continue;
                };
                if caller == provider {
                    continue;
                }
                let types = target
                    .param_locals()
                    .iter()
                    .map(|p| &p.ty)
                    .chain(std::iter::once(&target.ret_ty));
                let records: BTreeSet<_> = record_ids(module, types)
                    .into_iter()
                    .map(|id| module.structs[id.index()].name.as_str())
                    .collect();
                calls.push(object([
                    ("consumer", text(caller)),
                    ("caller", text(&function.name)),
                    ("site", location(&self.files, span)),
                    ("provider", text(provider)),
                    ("callee", text(&target.name)),
                    ("definition", location(&self.files, target.span)),
                    ("parameters", parameters(target)),
                    ("returns", text(&format!("{:?}", target.ret_ty))),
                    (
                        "signature_records",
                        Json::Array(records.iter().map(|n| text(n)).collect()),
                    ),
                    (
                        "changed_records",
                        Json::Array(records.intersection(changed).map(|n| text(n)).collect()),
                    ),
                ]));
            }
            // Construction or field access can use a dependency's layout
            // without calling any of its functions. Retain these separately.
            let types = function
                .locals
                .iter()
                .map(|local| &local.ty)
                .chain(std::iter::once(&function.ret_ty));
            if changed.is_empty() {
                continue;
            }
            for id in record_ids(module, types) {
                let def = &module.structs[id.index()];
                if changed.contains(def.name.as_str()) {
                    let Some(provider) = self.owner(def.span) else {
                        unresolved += 1;
                        continue;
                    };
                    if caller != provider {
                        users.push(object([
                            ("consumer", text(caller)),
                            ("function", text(&function.name)),
                            ("location", location(&self.files, function.span)),
                            ("provider", text(provider)),
                            ("record", text(&def.name)),
                            ("definition", location(&self.files, def.span)),
                        ]));
                    }
                }
            }
        }
        object([
            ("state", text("ran")),
            ("packages", Json::Array(self.packages.clone())),
            ("direct_calls", Json::Array(calls)),
            ("changed_layout_users", Json::Array(users)),
            ("unresolved", Json::Number(unresolved as f64)),
        ])
    }
}

// Follow nested record fields, tagged payloads, views and callback signatures.
// Visit each referenced type once even when recursive through an indirection.
fn record_ids<'a>(module: &'a Module, types: impl Iterator<Item = &'a Type>) -> BTreeSet<StructId> {
    let mut pending: Vec<_> = types.collect();
    let mut seen = HashSet::new();
    let mut ids = BTreeSet::new();
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match ty {
            Type::Struct(id) => {
                let def = &module.structs[id.index()];
                ids.insert(*id);
                pending.extend(def.fields.iter().map(|field| &field.ty));
            }
            Type::Enum(id) => {
                for variant in &module.enums[id.index()].variants {
                    pending.extend(&variant.payload);
                }
            }
            Type::Tuple(elements) => pending.extend(elements),
            Type::Array(inner, _) | Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } => {
                pending.push(inner)
            }
            Type::Table(id) | Type::Columns(id) | Type::ColumnsView { elem_type: id, .. } => {
                pending.push(&module.table_types[id.index()].elem_ty);
            }
            Type::Func(id) => {
                let signature = &module.func_sigs[id.index()];
                pending.extend(&signature.params);
                pending.push(&signature.ret);
            }
            _ => {}
        }
    }
    ids
}
