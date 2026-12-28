//! Advisory change explanations over the two exact verified modules used for the diff.
//! This never authorizes test reuse. MIR IDs and span changes can overestimate impact.
use super::{object, text, Json, Module};
use slime_mir::{
    compute_struct_layout,
    no_alloc::{allocation_paths, callees_of, AllocationPath},
    types::{LayoutRule, StructDef},
    Function,
};
use std::collections::{BTreeMap, BTreeSet};

use slime_diagnostics::{FileId, SourceMap};

pub(super) fn location(files: &SourceMap, span: slime_mir::Span) -> Json {
    let Some(file) = files.get(FileId(span.file)) else {
        return Json::Null;
    };
    let start = span.start as usize;
    if span.end <= span.start
        || span.end as usize > file.source().len()
        || !file.source().is_char_boundary(start)
    {
        return Json::Null;
    }
    let pos = file.line_col(span.start);
    object([
        ("file", text(file.name())),
        ("line", Json::Number(pos.line as f64)),
        ("column", Json::Number(pos.column as f64)),
        ("start_byte", Json::Number(span.start as f64)),
    ])
}

// Use the verified snapshot, never a second filesystem read. Avoid embedding
// generated content or absolute asset paths in diagnostics sent to an agent.
fn embedded_inputs(modules: [&Module; 2], files: [&SourceMap; 2]) -> [Vec<Json>; 2] {
    // Numeric file IDs belong to one snapshot. Compare exact logical sites
    // only, keeping moved or ambiguous sites separate from byte changes.
    let mut sites = BTreeMap::new();
    for (side, module) in modules.into_iter().enumerate() {
        for (span, _, bytes) in module.asset_inputs() {
            let file = files[side].get(FileId(span.file)).map(|f| f.name());
            let pair = sites
                .entry((file, span.start, span.end))
                .or_insert_with(|| [BTreeSet::new(), BTreeSet::new()]);
            pair[side].insert((span, blake3::hash(bytes).to_string(), bytes.len()));
        }
    }
    let mut rows = [Vec::new(), Vec::new()];
    for ((file, _, _), pair) in sites {
        let comparison = if file.is_none() || pair.iter().any(|set| set.len() > 1) {
            "unknown"
        } else if let (Some(before), Some(after)) = (pair[0].first(), pair[1].first()) {
            if before.1 == after.1 {
                "unchanged"
            } else {
                "changed"
            }
        } else {
            "unmatched"
        };
        for (side, inputs) in pair.into_iter().enumerate() {
            for (span, digest, bytes) in inputs {
                rows[side].push(object([
                    ("location", location(files[side], span)),
                    ("digest", text(&digest)),
                    ("bytes", Json::Number(bytes as f64)),
                    ("comparison", text(comparison)),
                ]));
            }
        }
    }
    rows
}

fn inputs(files: &SourceMap, embedded: Vec<Json>) -> Json {
    let sources = files
        .files()
        .map(|file| {
            object([
                ("file", text(file.name())),
                // Native editor hosts can check this without a third-party digest package.
                (
                    "sha256",
                    text(&slime_pkg::sha256_hex(file.source().as_bytes())),
                ),
                (
                    "digest",
                    text(&blake3::hash(file.source().as_bytes()).to_string()),
                ),
            ])
        })
        .collect();
    object([
        ("sources", Json::Array(sources)),
        ("embedded", Json::Array(embedded)),
    ])
}

pub(super) fn parameters(f: &Function) -> Json {
    Json::Array(
        f.param_locals()
            .iter()
            .map(|p| text(&format!("{:?}", p.ty)))
            .collect(),
    )
}

fn contract(f: Option<&Function>, files: &SourceMap) -> Json {
    let Some(f) = f else { return Json::Null };
    object([
        ("location", location(files, f.span)),
        ("public", Json::Bool(f.is_pub)),
        ("parameters", parameters(f)),
        ("returns", text(&format!("{:?}", f.ret_ty))),
        ("fast_math", Json::Bool(f.is_fast_math)),
        ("foreign", Json::Bool(f.extern_c.is_some())),
        ("end_byte", Json::Number(f.span.end as f64)),
        (
            "capabilities",
            Json::Array(f.needs.caps.iter().map(|c| text(c)).collect()),
        ),
        ("no_alloc", Json::Bool(f.is_no_alloc)),
        ("gpu", Json::Bool(f.gpu_stage.is_some())),
        (
            "shared_origins",
            text(&format!("{:#x}", f.return_loan_shared_mask)),
        ),
        (
            "mutable_origins",
            text(&format!("{:#x}", f.return_loan_mut_mask)),
        ),
        ("start_byte", Json::Number(f.span.start as f64)),
    ])
}

// Use the backend's actual layout rules. A null entry means there is no
// representation under that rule, e.g. a 64-bit field in a std430 buffer.
fn layout(module: &Module, def: &StructDef) -> Json {
    let number = |v: u32| Json::Number(f64::from(v));
    let shape = |rule| {
        let Some(layout) = compute_struct_layout(module, def.id, rule) else {
            return Json::Null;
        };
        object([
            ("size", number(layout.size)),
            ("alignment", number(layout.align)),
            (
                "fields",
                Json::Array(
                    layout
                        .fields
                        .iter()
                        .map(|f| {
                            object([
                                ("name", text(&f.name)),
                                ("offset", number(f.offset)),
                                ("size", number(f.size)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    };
    object([
        (
            "field_types",
            Json::Array(
                def.fields
                    .iter()
                    .map(|f| text(&format!("{:?}", f.ty)))
                    .collect(),
            ),
        ),
        ("copy", Json::Bool(def.is_copy)),
        ("abi", shape(LayoutRule::Abi)),
        ("wasm32", shape(LayoutRule::Wasm32Abi)),
        ("std140", shape(LayoutRule::Std140)),
        ("std430", shape(LayoutRule::Std430)),
    ])
}

fn changed_layouts<'a>(before: &'a Module, after: &'a Module) -> BTreeMap<&'a str, Json> {
    // Preserve duplicate display names rather than guessing which instantiation corresponds.
    let mut pairs = BTreeMap::<&str, [Vec<Json>; 2]>::new();
    for (side, module) in [before, after].into_iter().enumerate() {
        for def in &module.structs {
            pairs.entry(&def.name).or_default()[side].push(layout(module, def));
        }
    }
    pairs
        .into_iter()
        .filter(|(_, [old, new])| old != new)
        .map(|(name, [old, new])| {
            (
                name,
                object([
                    ("record", text(name)),
                    ("before", Json::Array(old)),
                    ("after", Json::Array(new)),
                ]),
            )
        })
        .collect()
}

// Compare @no_alloc witnesses by operation and call chain. Byte offsets
// move even when a provider only adds documentation.
struct AllocationSites<'a> {
    module: &'a Module,
    paths: Vec<AllocationPath>,
    no_alloc: bool,
}

impl<'a> AllocationSites<'a> {
    fn from_root(module: &'a Module, root: &str) -> Option<Self> {
        let mut matches = module.functions.iter().filter(|f| f.name == root);
        let (Some(f), None) = (matches.next(), matches.next()) else {
            return None;
        };
        Some(Self {
            module,
            paths: allocation_paths(module, f),
            no_alloc: f.is_no_alloc || f.gpu_stage.is_some(),
        })
    }

    fn route(&self, path: &AllocationPath) -> (&'static str, Vec<&'a str>) {
        let chain = path
            .hops
            .iter()
            .map(|(id, _)| self.module.functions[id.index()].name.as_str())
            .collect();
        (path.kind, chain)
    }

    fn first_unmatched(&self, other: &Self) -> Option<&AllocationPath> {
        let mut remaining = BTreeMap::new();
        for path in &other.paths {
            *remaining.entry(other.route(path)).or_insert(0usize) += 1;
        }
        for path in &self.paths {
            match remaining.get_mut(&self.route(path)) {
                Some(n) if *n > 0 => *n -= 1,
                _ => return Some(path),
            }
        }
        None
    }
}

fn allocation_summary(
    side: Option<&AllocationSites>,
    other: Option<&AllocationSites>,
    files: &SourceMap,
) -> Json {
    let Some(sites) = side else {
        return object([("state", text("unknown"))]);
    };
    // One changed witness per root keeps repeated steps and large callees
    // from flooding the editor. A missing counterpart cannot establish a delta.
    let changed = other
        .and_then(|old| sites.first_unmatched(old))
        .map(|path| {
            let hops = path
                .hops
                .iter()
                .map(|(id, span)| {
                    object([
                        ("function", text(&sites.module.functions[id.index()].name)),
                        ("location", location(files, *span)),
                    ])
                })
                .collect();
            object([("kind", text(path.kind)), ("hops", Json::Array(hops))])
        });
    object([
        ("state", text("ran")),
        ("no_alloc", Json::Bool(sites.no_alloc)),
        ("potential_sites", Json::Number(sites.paths.len() as f64)),
        ("first_unmatched_path", changed.unwrap_or(Json::Null)),
    ])
}

pub(super) fn allocation_change(root: &Json) -> Option<String> {
    let summary = |side| {
        let info = root.get(side)?;
        let sites = info.get("potential_sites")?.as_usize()?;
        let mut label = sites.to_string();
        if info.get("no_alloc") == Some(&Json::Bool(true)) {
            label.push_str(" @no_alloc");
        }
        if let Some(path) = info
            .get("first_unmatched_path")
            .filter(|p| **p != Json::Null)
        {
            let chain = path
                .get("hops")?
                .as_array()?
                .iter()
                .filter_map(|hop| hop.get("function")?.as_str())
                .collect::<Vec<_>>();
            label.push_str(&format!(
                " ({} via {})",
                path.get("kind")?.as_str()?,
                chain.join(" → ")
            ));
        }
        Some(label)
    };
    let before = summary("before");
    let after = summary("after");
    if before == after {
        return None;
    }
    Some(format!(
        "{}  potential allocation sites (static)  {} → {}",
        root.get("root")?.as_str()?,
        before.as_deref().unwrap_or("unknown"),
        after.as_deref().unwrap_or("unknown")
    ))
}

pub(super) fn report(
    before: &Module,
    after: &Module,
    old_context: &super::consumers::Context,
    new_context: &super::consumers::Context,
    case: &super::Case<'_>,
) -> Json {
    let original = &old_context.files;
    let proposed = &new_context.files;
    let [old_assets, new_assets] = embedded_inputs([before, after], [original, proposed]);
    let roots: BTreeSet<_> = case
        .init
        .into_iter()
        .chain(case.steps.iter().map(|s| s.function))
        .collect();
    let allocations = roots
        .into_iter()
        .map(|root| {
            let old = AllocationSites::from_root(before, root);
            let new = AllocationSites::from_root(after, root);
            object([
                ("root", text(root)),
                (
                    "before",
                    allocation_summary(old.as_ref(), new.as_ref(), original),
                ),
                (
                    "after",
                    allocation_summary(new.as_ref(), old.as_ref(), proposed),
                ),
            ])
        })
        .collect();
    let mut reverse = BTreeMap::<&str, BTreeSet<&str>>::new();
    let mut by_name = BTreeMap::<&str, [Option<&Function>; 2]>::new();
    let mut indirect = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    for (side, module) in [before, after].into_iter().enumerate() {
        for f in &module.functions {
            if by_name.entry(&f.name).or_default()[side]
                .replace(f)
                .is_some()
            {
                ambiguous.insert(f.name.as_str());
            }
            let (calls, unknown) = callees_of(f);
            if !unknown.is_empty() {
                indirect.insert(f.name.as_str());
            }
            for (id, _) in calls {
                let target = &module.functions[id.index()];
                reverse.entry(&target.name).or_default().insert(&f.name);
            }
        }
    }
    let mut changed = Vec::new();
    let mut affected = BTreeSet::new();
    for (&name, &[old, new]) in &by_name {
        if old != new || ambiguous.contains(name) {
            affected.insert(name);
            changed.push(object([
                ("symbol", text(name)),
                ("before", contract(old, original)),
                ("after", contract(new, proposed)),
            ]));
        }
    }
    let layouts = changed_layouts(before, after);
    let changed_records = layouts.keys().copied().collect();
    let consumers = object([
        (
            "scope",
            text("static package calls and MIR types in the selected target graph"),
        ),
        ("execution", text("unknown")),
        ("external_consumers", text("unknown")),
        ("before", old_context.consumers(before, &changed_records)),
        ("after", new_context.consumers(after, &changed_records)),
    ]);
    // Identical function MIR may reference a record by an unchanged numeric
    // ID. Typed users are evidence, not exhaustive. Keep the full local fallback.
    if !layouts.is_empty() {
        affected.extend(by_name.keys().copied());
    }
    let mut queue: Vec<_> = affected.iter().copied().collect();
    while let Some(name) = queue.pop() {
        if let Some(callers) = reverse.get(name) {
            for &caller in callers {
                if affected.insert(caller) {
                    queue.push(caller);
                }
            }
        }
    }
    let names = |set: BTreeSet<&str>| Json::Array(set.into_iter().map(text).collect());
    let mut kernels = super::shaders::compare(old_context, new_context, &mut changed);
    for f in &after.functions {
        if f.gpu_stage.is_some() && affected.contains(f.name.as_str()) {
            kernels.insert(&f.name);
        }
    }
    affected.extend(&kernels);
    object([
        (
            "scope",
            text("advisory MIR and shader changes with static caller impact"),
        ),
        ("inputs_before", inputs(original, old_assets)),
        ("inputs_after", inputs(proposed, new_assets)),
        (
            "layout_changes",
            Json::Array(layouts.into_values().collect()),
        ),
        ("abi_consumers", consumers),
        ("changed", Json::Array(changed)),
        ("affected", names(affected)),
        ("affected_kernels", names(kernels)),
        ("indirect_callers", names(indirect)),
        ("ambiguous_symbols", names(ambiguous)),
        ("tests", text("not run by diff")),
        ("allocations", Json::Array(allocations)),
        ("resources", text("unmeasured")),
        ("can_skip_tests", Json::Bool(false)),
    ])
}
