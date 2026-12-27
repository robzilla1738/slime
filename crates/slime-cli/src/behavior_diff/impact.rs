//! Advisory change explanations over the two exact verified modules used for the diff.
//! This never authorizes test reuse. MIR IDs and span changes can overestimate impact.
use super::{object, text, Json, Module};
use slime_mir::{no_alloc::callees_of, Function};
use std::collections::{BTreeMap, BTreeSet};

fn contract(f: Option<&Function>) -> Json {
    let Some(f) = f else { return Json::Null };
    object([
        ("public", Json::Bool(f.is_pub)),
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
