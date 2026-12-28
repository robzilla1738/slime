//! Shader functions may have no native MIR counterpart. Walk both shader
//! graphs independently from the host ABI, including removed dependencies.
use super::{consumers::Context, impact::location, object, text, Json};
use slime_gpu::ir::{GpuFuncId, GpuFunction, GpuModule};
use std::collections::{BTreeMap, BTreeSet};

type Entry<'a> = (usize, &'a GpuFunction);

fn describe(ctx: &Context, entry: Option<Entry<'_>>) -> Json {
    let Some((index, f)) = entry else {
        return Json::Null;
    };
    let span = ctx
        .gpu
        .as_ref()
        .and_then(|g| g.func_span(GpuFuncId(index as u32)));
    object([
        ("gpu", Json::Bool(true)),
        ("capabilities", Json::Array(Vec::new())),
        (
            "start_byte",
            span.map_or(Json::Null, |s| Json::Number(s.start.into())),
        ),
        (
            "end_byte",
            span.map_or(Json::Null, |s| Json::Number(s.end.into())),
        ),
        (
            "stage",
            f.stage
                .as_ref()
                .map_or(Json::Null, |stage| text(&format!("{stage:?}"))),
        ),
        (
            "workgroup_size",
            f.workgroup_size.map_or(Json::Null, |size| {
                Json::Array(size.into_iter().map(|x| Json::Number(x.into())).collect())
            }),
        ),
        (
            "location",
            span.map_or(Json::Null, |s| {
                location(&ctx.files, slime_mir::Span::new(s.file, s.start, s.end))
            }),
        ),
    ])
}

fn resources_changed(a: &GpuModule, b: &GpuModule) -> bool {
    a.structs != b.structs
        || a.constants != b.constants
        || a.globals != b.globals
        || a.storage_params != b.storage_params
        || a.pointwise != b.pointwise
        || a.binding_overrides != b.binding_overrides
        || a.soa_vertex_columns != b.soa_vertex_columns
}

pub(super) fn compare<'a>(
    a: &'a Context,
    b: &'a Context,
    changes: &mut Vec<Json>,
) -> BTreeSet<&'a str> {
    let mut functions = BTreeMap::<&str, [Option<Entry>; 2]>::new();
    let mut reverse = BTreeMap::<&str, BTreeSet<&str>>::new();
    let mut entries = BTreeSet::new();
    let mut all = match (&a.gpu, &b.gpu) {
        (Some(old), Some(new)) => resources_changed(old, new),
        (None, None) => return entries,
        _ => true,
    };
    for (side, ctx) in [a, b].into_iter().enumerate() {
        let Some(module) = &ctx.gpu else { continue };
        for (i, f) in module.functions.iter().enumerate() {
            let name = f.name.as_str();
            if f.stage.is_some() {
                entries.insert(name);
            }
            all |= functions.entry(name).or_default()[side]
                .replace((i, f))
                .is_some();
            for id in slime_gpu::validate::direct_callees(f) {
                if let Some(callee) = module.functions.get(id.0 as usize) {
                    reverse.entry(&callee.name).or_default().insert(name);
                } else {
                    all = true;
                }
            }
        }
    }
    let mut touched = BTreeSet::new();
    for (name, [old, new]) in functions {
        // Include index changes: a stable numeric call target can refer to a
        // different symbol after an insertion or removal.
        if old != new {
            touched.insert(name);
            if entries.contains(name) {
                changes.push(object([
                    ("symbol", text(name)),
                    ("before", describe(a, old)),
                    ("after", describe(b, new)),
                ]));
            }
        }
    }
    if !all {
        let mut queue: Vec<_> = touched.iter().copied().collect();
        while let Some(name) = queue.pop() {
            for &caller in reverse.get(name).into_iter().flatten() {
                if touched.insert(caller) {
                    queue.push(caller);
                }
            }
        }
        entries.retain(|name| touched.contains(name));
    }
    entries
}
