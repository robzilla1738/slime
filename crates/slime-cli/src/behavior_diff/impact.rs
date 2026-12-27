//! Advisory change explanations over the two exact verified modules used for the diff.
//! This never authorizes test reuse. MIR IDs and span changes can overestimate impact.
use super::{object, text, Json, Module};
use slime_mir::{
    compute_struct_layout,
    no_alloc::callees_of,
    types::{LayoutRule, StructDef},
    Function,
};
use std::collections::{BTreeMap, BTreeSet};

fn contract(f: Option<&Function>) -> Json {
    let Some(f) = f else { return Json::Null };
    object([
        ("public", Json::Bool(f.is_pub)),
        (
            "parameters",
            Json::Array(
                f.param_locals()
                    .iter()
                    .map(|p| text(&format!("{:?}", p.ty)))
                    .collect(),
            ),
        ),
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

fn changed_layouts(before: &Module, after: &Module) -> Vec<Json> {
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
            object([
                ("record", text(name)),
                ("before", Json::Array(old)),
                ("after", Json::Array(new)),
            ])
        })
        .collect()
}

pub(super) fn report(before: &Module, after: &Module) -> Json {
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
                ("before", contract(old)),
                ("after", contract(new)),
            ]));
        }
    }
    let layouts = changed_layouts(before, after);
    // Identical function MIR may reference a record by an unchanged numeric
    // ID. Until layout consumers can be proved, include every local caller.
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
    let kernels = after
        .functions
        .iter()
        .filter(|f| f.gpu_stage.is_some() && affected.contains(f.name.as_str()))
        .map(|f| text(&f.name))
        .collect();
    object([
        (
            "scope",
            text("advisory MIR changes and direct-call closure only"),
        ),
        ("layout_changes", Json::Array(layouts)),
        ("changed", Json::Array(changed)),
        ("affected", names(affected)),
        ("affected_kernels", Json::Array(kernels)),
        ("indirect_callers", names(indirect)),
        ("ambiguous_symbols", names(ambiguous)),
        ("tests", text("not run by diff")),
        ("resources", text("unmeasured")),
        ("can_skip_tests", Json::Bool(false)),
    ])
}
