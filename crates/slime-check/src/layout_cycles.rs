//! Prove finite value layouts and finite nominal specializations separately.
//! A handle breaks an inline cycle but still needs a concrete pointee type.
use super::{resolve_hir_type, DefId, Diagnostic, DiagnosticBag, HirModule, HirVariantKind, Ty};
use std::collections::{hash_map::Entry, BTreeMap, HashMap, HashSet};
use std::hash::Hash;

type Parameter = (DefId, usize);
type Uses = HashMap<Parameter, Storage>;
type Graph<'a, K> = BTreeMap<K, Vec<(K, &'a str)>>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
enum Storage {
    #[default]
    Unused,
    Indirect,
    Inline,
}

// Visit even erased arguments: they can still occur in a specialization key.
fn walk(ty: &Ty, storage: Storage, uses: &Uses, visit: &mut dyn FnMut(&Ty, Storage)) {
    use Storage::{Indirect, Unused};
    visit(ty, storage);
    let mut child = |t: &Ty, mode| walk(t, storage.min(mode), uses, visit);
    match ty {
        Ty::Named(id, args) => {
            for (index, arg) in args.iter().enumerate() {
                child(arg, uses.get(&(*id, index)).copied().unwrap_or_default());
            }
        }
        Ty::Option(t) | Ty::Array(t, _) | Ty::Range(t) | Ty::DiffWitness(t) | Ty::Owned(t) | Ty::Iter(t)
        | Ty::RecvState(t) | Ty::SendOwnedResult(t) | Ty::RecvWaitResult(t) | Ty::SendWaitResult(t) | Ty::WaitEvent(t) => child(t, storage),
        Ty::Shared(t) | Ty::Box(t) | Ty::Ptr(t) | Ty::MutPtr(t) | Ty::Chan(t) | Ty::Lock(t) => child(t, Indirect),
        Ty::Secret(t) => child(t, storage),
        Ty::Tuple(fields) => fields.iter().for_each(|t| child(t, storage)),
        Ty::Result(a, b) => {
            child(a, storage);
            child(b, storage);
        }
        Ty::VecList(t) | Ty::Table(t) | Ty::Columns(t) | Ty::Id(t) | Ty::Slice(t) | Ty::Set(t) => child(t, Indirect),
        Ty::Map(a, b) | Ty::MapEntry(a, b) => {
            child(a, Indirect);
            child(b, Indirect);
        }
        Ty::Tape(t) => child(t, Unused),
        Ty::Run(a, b) => {
            child(a, Unused);
            child(b, Unused);
        }
        Ty::Branch(a, b, c) => {
            child(a, Unused);
            child(b, Unused);
            child(c, Unused);
        }
        Ty::Fn { params, ret, .. } => {
            for (_, arg) in params {
                child(arg, Unused);
            }
            child(ret, Unused);
        }
        _ => {}
    }
}

// A wrapper can forward a parameter to another wrapper before any field
// actually stores it. Each parameter advances at most twice in this lattice.
fn parameter_uses(fields: &[(DefId, &str, Ty)]) -> Uses {
    let mut uses = Uses::new();
    loop {
        let mut next = uses.clone();
        for (owner, _, ty) in fields {
            walk(ty, Storage::Inline, &uses, &mut |t, mode| {
                if let Ty::TypeParam(index, _) = t {
                    let slot = next.entry((*owner, *index as usize)).or_default();
                    *slot = (*slot).max(mode);
                }
            });
        }
        if uses == next {
            return uses;
        }
        uses = next;
    }
}

// Find a nonempty path, retaining field and variant names for diagnostics.
fn path<'a, K: Copy + Ord + Hash>(graph: &Graph<'a, K>, from: K, to: K) -> Option<Vec<&'a str>> {
    let mut pending = vec![from];
    let mut parents = HashMap::new();
    while let Some(node) = pending.pop() {
        for &(next, label) in graph.get(&node).into_iter().flatten() {
            if next == to {
                let mut labels = vec![label];
                let mut current = node;
                while current != from {
                    let (parent, step) = parents[&current];
                    labels.push(step);
                    current = parent;
                }
                labels.reverse();
                return Some(labels);
            }
            if next != from {
                if let Entry::Vacant(entry) = parents.entry(next) {
                    entry.insert((node, label));
                    pending.push(next);
                }
            }
        }
    }
    None
}

pub(super) fn check(hir: &HirModule, diagnostics: &mut DiagnosticBag) {
    let mut fields = Vec::new();
    for record in hir.structs.values() {
        for field in &record.fields {
            fields.push((
                record.def_id,
                field.name.as_str(),
                resolve_hir_type(hir, &field.ty),
            ));
        }
    }
    for decl in hir.enums.values() {
        for variant in &decl.variants {
            let mut add = |ty| {
                fields.push((
                    decl.def_id,
                    variant.name.as_str(),
                    resolve_hir_type(hir, ty),
                ))
            };
            match &variant.kind {
                HirVariantKind::Unit => {}
                HirVariantKind::Tuple(items) => items.iter().for_each(add),
                HirVariantKind::Struct(items) => items.iter().for_each(|field| add(&field.ty)),
            }
        }
    }
    fields.sort_by_key(|(id, _, _)| *id);
    let uses = parameter_uses(&fields);
    let mut inline = Graph::new();
    let mut flow = Graph::new();
    let mut growing = Vec::new();
    for (owner, label, ty) in &fields {
        walk(ty, Storage::Inline, &uses, &mut |t, mode| {
            let Ty::Named(target, args) = t else { return };
            if mode == Storage::Unused {
                return;
            }
            if mode == Storage::Inline {
                inline.entry(*owner).or_default().push((*target, *label));
            }
            // Passing T through preserves its depth. Passing e.g. Option<T>
            // adds a layer. Only a cycle carrying that layer can grow forever.
            for (index, arg) in args.iter().enumerate() {
                let dest = (*target, index);
                walk(arg, Storage::Unused, &uses, &mut |inner, _| {
                    if let Ty::TypeParam(param, _) = inner {
                        let source = (*owner, *param as usize);
                        flow.entry(source).or_default().push((dest, *label));
                        if !matches!(arg, Ty::TypeParam(..)) {
                            growing.push((source, dest, *label));
                        }
                    }
                });
            }
        });
    }

    let mut reported = HashSet::new();
    for &root in inline.keys() {
        if let Some(steps) = path(&inline, root, root) {
            let def = &hir.defs[root.0 as usize];
            let name = &def.name;
            let route = steps.join(" -> ");
            reported.insert(root);
            let message = format!(
                "recursive value type `{name}` has infinite size (`{name} -> {route} -> {name}`)"
            );
            diagnostics.push(
                Diagnostic::error(message)
                    .with_code("E0408")
                    .with_primary(def.span, "direct value-type cycle without indirection")
                    .with_help("break the cycle using `Id<T>` into a `table<T>`, or `Vec<T>`"),
            );
        }
    }
    for (source, dest, label) in growing {
        let (owner, _) = source;
        if !reported.contains(&owner) && path(&flow, dest, source).is_some() {
            reported.insert(owner);
            let def = &hir.defs[owner.0 as usize];
            diagnostics.push(
                Diagnostic::error(format!(
                    "unbounded generic specialization of `{}` through `{label}`",
                    def.name
                ))
                .with_code("E0408")
                .with_primary(def.span, "recursive arguments gain a layer on every cycle"),
            );
        }
    }
}
