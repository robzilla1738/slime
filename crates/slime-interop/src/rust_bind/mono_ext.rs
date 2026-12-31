//! General-purpose generic monomorphization extensions for `rust_bind`:
//! 1. `Eq + Hash` keyed generic `Map<K, V, ..defaults>` / `Set<K, ..defaults>` containers.
//! 2. Safe public generic free functions bounded by traits proven implemented on scalars.
//! 3. Safe public generic free functions bounded by `IntoIterator` (instantiated with `Vec<i64>`).
//! 4. Safe provided `&self -> &[u8]` methods on traits whose scalar impls are proven in rustdoc JSON.
//!
//! Zero crate-name hardcoding: every candidate is admitted solely from rustdoc JSON structure,
//! canonical std paths, and explicit `trait.implementations` / `where` predicate verification.

use super::mono::{
    is_allowed_scalar_bound, is_assoc_item_of, is_generic_param, is_marker_bound, is_sized_bound,
    STD_EQ, STD_HASH,
};
use super::traits::{STD_CLONE, STD_DEBUG, STD_DEFAULT, STD_PARTIAL_EQ, STD_SIZED};
use super::*;

const STD_INTO_ITERATOR: &[&[&str]] = &[
    &["core", "iter", "traits", "collect", "IntoIterator"],
    &["core", "iter", "IntoIterator"],
    &["std", "iter", "traits", "collect", "IntoIterator"],
    &["std", "iter", "IntoIterator"],
];
const STD_ALLOCATOR: &[&[&str]] = &[
    &["core", "alloc", "Allocator"],
    &["std", "alloc", "Allocator"],
];
const STD_BUILD_HASHER: &[&[&str]] = &[
    &["core", "hash", "BuildHasher"],
    &["std", "hash", "BuildHasher"],
];
const STD_BORROW: &[&[&str]] = &[
    &["core", "borrow", "Borrow"],
    &["std", "borrow", "Borrow"],
];

const ONE_PARAM_SCALARS: &[(&str, &str)] = &[
    ("u8", "u8"),
    ("u32", "u32"),
    ("i64", "i64"),
    ("f64", "f64"),
];
const TWO_PARAM_SCALAR_PAIRS: &[(&str, &str)] = &[
    ("u32", "i32"),
    ("u32", "f32"),
    ("u64", "i64"),
    ("u64", "f64"),
];
const SAFE_BYTES_SCALARS: &[&str] = &["u32", "u64", "i64", "f64"];

#[derive(Clone)]
pub(super) struct MapSetMonoSpec {
    pub orig_key: ItemKey,
    pub synth_key: ItemKey,
    pub mod_path: Vec<String>,
    pub export_name: String,
    pub slime_name: String,
    pub rust_ty_path: String,
    pub rust_call_path: String,
    pub key_param: String,
    pub val_param: Option<String>,
    pub defaulted_params: BTreeSet<String>,
    pub key_is_string: bool,
}

pub(super) struct MapSetMonoContext {
    pub orig_key: ItemKey,
    pub synth_key: ItemKey,
    pub slime_name: String,
    pub key_param: String,
    pub val_param: Option<String>,
}

impl MapSetMonoContext {
    pub(super) fn resolve_self_struct(&self, crate_idx: usize, rp: &Json) -> Option<MappedType> {
        let id = rp.get("id").and_then(Json::as_id)?;
        if crate_idx != self.orig_key.crate_idx || id != self.orig_key.id {
            return None;
        }
        let args = rp
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|ab| ab.get("args"))
            .and_then(Json::as_array)?;
        let expected_req = if self.val_param.is_some() { 2 } else { 1 };
        if args.len() < expected_req {
            return None;
        }
        if args[0].get("type")?.get("generic").and_then(Json::as_str)? != self.key_param {
            return None;
        }
        if let Some(vp) = &self.val_param {
            if args[1].get("type")?.get("generic").and_then(Json::as_str)? != vp {
                return None;
            }
        }
        Some(MappedType::Handle {
            slime: self.slime_name.clone(),
            key: Some(self.synth_key.clone()),
        })
    }
}

/// Partition non-synthetic generic params of a struct into `(required, defaulted)`.
/// Rejects lifetimes and const generics so `S::<K, V>` / `S::<K>` syntax stays exact.
fn struct_type_params_with_defaults(generics: Option<&Json>) -> Option<(Vec<String>, BTreeSet<String>)> {
    let params = generics?.get("params")?.as_array()?;
    let mut required = Vec::new();
    let mut defaulted = BTreeSet::new();
    for p in params {
        let kind = p.get("kind")?;
        if kind.get("lifetime").is_some() || kind.get("const").is_some() {
            return None;
        }
        let Some(tp) = kind.get("type") else {
            continue;
        };
        if tp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false) {
            continue;
        }
        let name = p.get("name")?.as_str()?.to_owned();
        if tp.get("default").is_some_and(|d| !matches!(d, Json::Null)) {
            defaulted.insert(name);
        } else {
            required.push(name);
        }
    }
    Some((required, defaulted))
}

fn collect_param_bounds(generics: Option<&Json>, pname: &str) -> Option<Vec<Json>> {
    let mut bounds = Vec::new();
    if let Some(params) = generics.and_then(|g| g.get("params")).and_then(Json::as_array) {
        for p in params {
            if p.get("name").and_then(Json::as_str) == Some(pname) {
                if let Some(bs) = p
                    .get("kind")
                    .and_then(|k| k.get("type"))
                    .and_then(|t| t.get("bounds"))
                    .and_then(Json::as_array)
                {
                    bounds.extend(bs.iter().cloned());
                }
            }
        }
    }
    if let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    {
        for pr in preds {
            let Some(bp) = pr.get("bound_predicate") else {
                continue;
            };
            if !bp.get("type").is_some_and(|t| is_generic_param(t, pname)) {
                continue;
            }
            if bp
                .get("generic_params")
                .and_then(Json::as_array)
                .is_some_and(|gp| !gp.is_empty())
            {
                return None;
            }
            if let Some(bs) = bp.get("bounds").and_then(Json::as_array) {
                bounds.extend(bs.iter().cloned());
            }
        }
    }
    Some(bounds)
}

fn is_build_hasher_bound(doc: &CrateDoc, tid: &str) -> bool {
    is_std_item(doc, tid, STD_BUILD_HASHER)
}

fn is_allocator_bound(doc: &CrateDoc, tid: &str) -> bool {
    if is_std_item(doc, tid, STD_ALLOCATOR) {
        return true;
    }
    let Some(entry) = doc.paths.as_ref().and_then(|pm| pm.get(tid)) else {
        return false;
    };
    let is_ext_alloc = entry
        .get("crate_id")
        .and_then(Json::as_u64)
        .and_then(|cid| doc.external_crates.get(&cid.to_string()))
        .is_some_and(|n| n == "allocator_api2");
    if !is_ext_alloc {
        return false;
    }
    entry
        .get("path")
        .and_then(Json::as_array)
        .is_some_and(|segs| {
            let names: Vec<&str> = segs.iter().filter_map(Json::as_str).collect();
            names == ["allocator_api2", "alloc", "Allocator"]
        })
}

fn is_equivalent_trait(doc: &CrateDoc, tr: &Json) -> bool {
    let path = tr.get("path").and_then(Json::as_str).unwrap_or("");
    if path == "Equivalent" || path.ends_with("::Equivalent") {
        if let Some(id) = tr.get("id").and_then(Json::as_id) {
            if let Some(entry) = doc.paths.as_ref().and_then(|pm| pm.get(&id)) {
                let is_eq_crate = entry
                    .get("crate_id")
                    .and_then(Json::as_u64)
                    .and_then(|cid| doc.external_crates.get(&cid.to_string()))
                    .is_some_and(|n| n == "equivalent");
                if is_eq_crate {
                    return true;
                }
            }
        }
    }
    false
}

fn impl_requires_eq_and_hash(doc: &CrateDoc, s: &Json, key_param: &str) -> bool {
    let Some(impls) = s.get("impls").and_then(Json::as_array) else {
        return false;
    };
    for iid in impls {
        let Some(imp) = iid
            .as_id()
            .and_then(|id| doc.index.get(&id))
            .and_then(|it| it.get("inner"))
            .and_then(|i| i.get("impl"))
        else {
            continue;
        };
        if imp.get("trait").is_some_and(|t| !matches!(t, Json::Null))
            || imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false)
            || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
        {
            continue;
        }
        let Some(bs) = collect_param_bounds(imp.get("generics"), key_param) else {
            continue;
        };
        let mut has_eq = false;
        let mut has_hash = false;
        for b in bs {
            if let Some(tid) = b
                .get("trait_bound")
                .and_then(|tb| tb.get("trait"))
                .and_then(|t| t.get("id"))
                .and_then(Json::as_id)
            {
                has_eq |= is_std_item(doc, &tid, STD_EQ);
                has_hash |= is_std_item(doc, &tid, STD_HASH);
            }
        }
        if has_eq && has_hash {
            return true;
        }
    }
    false
}

fn check_map_set_impl_predicates(
    doc: &CrateDoc,
    generics: Option<&Json>,
    key_param: &str,
    val_param: Option<&str>,
    defaulted: &BTreeSet<String>,
) -> bool {
    let Some(g) = generics else { return true };
    if let Some(params) = g.get("params").and_then(Json::as_array) {
        for p in params {
            let Some(kind) = p.get("kind") else { return false };
            if kind.get("lifetime").is_some() || kind.get("const").is_some() {
                return false;
            }
            let Some(tp) = kind.get("type") else { continue };
            if tp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(pname) = p.get("name").and_then(Json::as_str) else {
                return false;
            };
            let is_kv = pname == key_param || val_param == Some(pname);
            let is_def = defaulted.contains(pname);
            if !is_kv && !is_def {
                return false;
            }
            let bs = tp.get("bounds").and_then(Json::as_array).map(Vec::as_slice).unwrap_or(&[]);
            for b in bs {
                if !map_set_bound_ok(doc, b, is_def) {
                    return false;
                }
            }
        }
    }
    if let Some(preds) = g.get("where_predicates").and_then(Json::as_array) {
        for pr in preds {
            let Some(bp) = pr.get("bound_predicate") else {
                return false;
            };
            if bp
                .get("generic_params")
                .and_then(Json::as_array)
                .is_some_and(|gp| !gp.is_empty())
            {
                return false;
            }
            let Some(pname) = bp.get("type").and_then(|t| t.get("generic")).and_then(Json::as_str) else {
                return false;
            };
            let is_kv = pname == key_param || val_param == Some(pname);
            let is_def = defaulted.contains(pname);
            if !is_kv && !is_def {
                return false;
            }
            let Some(bs) = bp.get("bounds").and_then(Json::as_array) else {
                return false;
            };
            if !bs.iter().all(|b| map_set_bound_ok(doc, b, is_def)) {
                return false;
            }
        }
    }
    true
}

fn map_set_bound_ok(doc: &CrateDoc, b: &Json, allow_default_bounds: bool) -> bool {
    if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
        return outlives == "'static";
    }
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    if tb
        .get("generic_params")
        .and_then(Json::as_array)
        .is_some_and(|gp| !gp.is_empty())
    {
        return false;
    }
    let Some(tr) = tb.get("trait") else {
        return false;
    };
    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
        return false;
    };
    if is_allowed_scalar_bound(doc, &tid)
        || is_std_item(doc, &tid, STD_CLONE)
        || is_std_item(doc, &tid, STD_DEBUG)
        || is_std_item(doc, &tid, STD_DEFAULT)
    {
        return true;
    }
    if allow_default_bounds {
        return is_build_hasher_bound(doc, &tid)
            || is_allocator_bound(doc, &tid)
            || is_marker_bound(doc, &tid);
    }
    false
}

/// Checks if a method's generic params represent at most one lookup param `Q`
/// bounded by `Equivalent<K>` or `K: Borrow<Q>`, returning `Some(Some("Q"))` for lookup methods,
/// `Some(None)` for non-generic methods, or `None` if unsupported.
fn map_set_method_query_param(
    doc: &CrateDoc,
    generics: Option<&Json>,
    key_param: &str,
    defaulted: &BTreeSet<String>,
) -> Option<Option<String>> {
    let Some(g) = generics else { return Some(None) };
    let mut query_param: Option<String> = None;
    if let Some(params) = g.get("params").and_then(Json::as_array) {
        for p in params {
            let kind = p.get("kind")?;
            if kind.get("const").is_some() {
                return None;
            }
            if kind.get("lifetime").is_some() {
                continue;
            }
            let Some(tp) = kind.get("type") else { continue };
            if tp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false) {
                return None;
            }
            let pname = p.get("name")?.as_str()?.to_owned();
            if query_param.is_some() {
                return None;
            }
            if let Some(bs) = tp.get("bounds").and_then(Json::as_array) {
                if !bs.iter().all(|b| is_query_bound_ok(doc, b, key_param)) {
                    return None;
                }
            }
            query_param = Some(pname);
        }
    }
    if let Some(preds) = g.get("where_predicates").and_then(Json::as_array) {
        for pr in preds {
            let bp = pr.get("bound_predicate")?;
            if bp
                .get("generic_params")
                .and_then(Json::as_array)
                .is_some_and(|gp| !gp.is_empty())
            {
                return None;
            }
            let pname = bp.get("type")?.get("generic")?.as_str()?;
            let bs = bp.get("bounds")?.as_array()?;
            if Some(pname) == query_param.as_deref() {
                if !bs.iter().all(|b| is_query_bound_ok(doc, b, key_param)) {
                    return None;
                }
            } else if pname == key_param {
                let q = query_param.as_deref()?;
                let borrow_ok = bs.iter().all(|b| {
                    let Some(tr) = b.get("trait_bound").and_then(|tb| tb.get("trait")) else {
                        return false;
                    };
                    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
                        return false;
                    };
                    if is_allowed_scalar_bound(doc, &tid) {
                        return true;
                    }
                    is_std_item(doc, &tid, STD_BORROW)
                        && tr
                            .get("args")
                            .and_then(|a| a.get("angle_bracketed"))
                            .and_then(|ab| ab.get("args"))
                            .and_then(Json::as_array)
                            .is_some_and(|args| {
                                args.len() == 1
                                    && args[0].get("type").is_some_and(|t| is_generic_param(t, q))
                            })
                });
                if !borrow_ok {
                    return None;
                }
            } else if defaulted.contains(pname) {
                if !bs.iter().all(|b| map_set_bound_ok(doc, b, true)) {
                    return None;
                }
            } else {
                return None;
            }
        }
    }
    Some(query_param)
}

fn is_query_bound_ok(doc: &CrateDoc, b: &Json, key_param: &str) -> bool {
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    if tb
        .get("generic_params")
        .and_then(Json::as_array)
        .is_some_and(|gp| !gp.is_empty())
    {
        return false;
    }
    if is_sized_bound(b) {
        return true;
    }
    let Some(tr) = tb.get("trait") else {
        return false;
    };
    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
        return false;
    };
    if is_allowed_scalar_bound(doc, &tid) {
        return true;
    }
    is_equivalent_trait(doc, tr)
        && tr
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|ab| ab.get("args"))
            .and_then(Json::as_array)
            .is_some_and(|args| {
                args.len() == 1
                    && args[0]
                        .get("type")
                        .is_some_and(|t| is_generic_param(t, key_param))
            })
}

/// Returns concrete primitive names (`"u8"`, `"u32"`, `"i64"`, ...) proven to implement
/// `trait_id` via concrete non-generic, non-negative, unconstrained impls in `doc`.
fn trait_scalar_impls(doc: &CrateDoc, trait_id: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(impls) = doc
        .index
        .get(trait_id)
        .and_then(|it| it.get("inner"))
        .and_then(|i| i.get("trait"))
        .and_then(|t| t.get("implementations"))
        .and_then(Json::as_array)
    else {
        return out;
    };
    for iid in impls {
        let Some(imp) = iid
            .as_id()
            .and_then(|id| doc.index.get(&id))
            .and_then(|it| it.get("inner"))
            .and_then(|i| i.get("impl"))
        else {
            continue;
        };
        if imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
            || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
        {
            continue;
        }
        let has_extra_bounds = imp
            .get("generics")
            .and_then(|g| g.get("params"))
            .and_then(Json::as_array)
            .is_some_and(|ps| !ps.is_empty())
            || imp
                .get("generics")
                .and_then(|g| g.get("where_predicates"))
                .and_then(Json::as_array)
                .is_some_and(|ws| !ws.is_empty());
        if has_extra_bounds {
            continue;
        }
        if let Some(prim) = imp
            .get("for")
            .and_then(|f| f.get("primitive"))
            .and_then(Json::as_str)
        {
            out.insert(prim.to_owned());
        }
    }
    out
}

fn scalar_satisfies_bound(doc: &CrateDoc, b: &Json, scalar: &str) -> bool {
    if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
        return outlives == "'static";
    }
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    if tb
        .get("generic_params")
        .and_then(Json::as_array)
        .is_some_and(|gp| !gp.is_empty())
    {
        return false;
    }
    let Some(tr) = tb.get("trait") else {
        return false;
    };
    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
        return false;
    };
    let has_args = tr
        .get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .is_some_and(|ab| {
            ab.get("args").and_then(Json::as_array).is_some_and(|a| !a.is_empty())
                || ab
                    .get("constraints")
                    .and_then(Json::as_array)
                    .is_some_and(|c| !c.is_empty())
        });
    if has_args {
        return false;
    }
    if is_allowed_scalar_bound(doc, &tid) {
        // `f64`/`f32` do not implement `Eq`/`Ord`/`Hash`.
        if matches!(scalar, "f32" | "f64")
            && (is_std_item(doc, &tid, STD_EQ)
                || is_std_item(doc, &tid, super::mono::STD_HASH)
                || is_std_item(doc, &tid, super::traits::STD_ORD))
        {
            return false;
        }
        return true;
    }
    trait_scalar_impls(doc, &tid).contains(scalar)
}

fn collect_fn_type_params(generics: Option<&Json>) -> Option<Vec<String>> {
    let params = generics?.get("params")?.as_array()?;
    let mut out = Vec::new();
    for p in params {
        let kind = p.get("kind")?;
        if kind.get("lifetime").is_some() || kind.get("const").is_some() {
            return None;
        }
        let Some(tp) = kind.get("type") else {
            continue;
        };
        if tp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false) {
            return None;
        }
        out.push(p.get("name")?.as_str()?.to_owned());
    }
    (!out.is_empty()).then_some(out)
}

fn all_where_predicates_target(generics: Option<&Json>, allowed: &[String]) -> bool {
    let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    else {
        return true;
    };
    preds.iter().all(|pr| {
        let Some(bp) = pr.get("bound_predicate") else {
            return false;
        };
        if bp
            .get("generic_params")
            .and_then(Json::as_array)
            .is_some_and(|gp| !gp.is_empty())
        {
            return false;
        }
        bp.get("type")
            .and_then(|t| t.get("generic"))
            .and_then(Json::as_str)
            .is_some_and(|n| allowed.iter().any(|a| a == n))
    })
}

fn is_shared_byte_slice(ty: &Json) -> bool {
    let Some(br) = ty.get("borrowed_ref") else {
        return false;
    };
    if br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false) {
        return false;
    }
    br.get("type")
        .and_then(|t| t.get("slice"))
        .and_then(|s| s.get("primitive"))
        .and_then(Json::as_str)
        == Some("u8")
}

fn is_shared_self_ref(ty: &Json) -> bool {
    let Some(br) = ty.get("borrowed_ref") else {
        return false;
    };
    if br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false) {
        return false;
    }
    br.get("type").is_some_and(|t| is_generic_param(t, "Self"))
}

impl BindCtx<'_> {
    pub(super) fn discover_map_set_mono_structs(&mut self, top_items: &[CollectedItem]) {
        for entry in top_items {
            let doc = &self.crates[entry.key.crate_idx];
            let Some(item) = doc.index.get(&entry.key.id) else {
                continue;
            };
            if is_doc_hidden(item) {
                continue;
            }
            let Some(s) = item.get("inner").and_then(|i| i.get("struct")) else {
                continue;
            };
            if is_unsized_struct(&doc.index, s) {
                continue;
            }
            let Some((req, defaulted)) = struct_type_params_with_defaults(s.get("generics")) else {
                continue;
            };
            if !(req.len() == 1 || req.len() == 2) {
                continue;
            }
            let key_param = req[0].clone();
            let val_param = req.get(1).cloned();
            if !impl_requires_eq_and_hash(doc, s, &key_param) {
                continue;
            }
            let prefix = sanitize_ident(&self.crate_name);
            let base_rust = rust_item_path(&prefix, &entry.mod_path, None, &entry.export_name);
            let variants: Vec<(bool, &str, String, String)> = if val_param.is_some() {
                vec![
                    (true, "String_i64", format!("{base_rust}<String, i64>"), format!("{base_rust}::<String, i64>")),
                    (false, "i64_i64", format!("{base_rust}<i64, i64>"), format!("{base_rust}::<i64, i64>")),
                ]
            } else {
                vec![
                    (true, "String", format!("{base_rust}<String>"), format!("{base_rust}::<String>")),
                    (false, "i64", format!("{base_rust}<i64>"), format!("{base_rust}::<i64>")),
                ]
            };
            for (key_is_string, tag, rust_ty_path, rust_call_path) in variants {
                let synth_key = ItemKey {
                    crate_idx: entry.key.crate_idx,
                    id: format!("{}#mapset#{tag}", entry.key.id),
                };
                let raw_name = format!("{}_{tag}", entry.export_name);
                let slime_name = self.alloc_slime_name(&synth_key, &entry.mod_path, &raw_name);
                self.item_rust_paths.insert(synth_key.clone(), rust_ty_path.clone());
                self.handle_ids.insert(synth_key.clone());
                self.handles.insert(slime_name.clone());
                self.map_set_mono_structs.push(MapSetMonoSpec {
                    orig_key: entry.key.clone(),
                    synth_key,
                    mod_path: entry.mod_path.clone(),
                    export_name: entry.export_name.clone(),
                    slime_name,
                    rust_ty_path,
                    rust_call_path,
                    key_param: key_param.clone(),
                    val_param: val_param.clone(),
                    defaulted_params: defaulted.clone(),
                    key_is_string,
                });
            }
        }
    }

    pub(super) fn emit_map_set_mono_structs(&mut self) {
        let specs = std::mem::take(&mut self.map_set_mono_structs);
        let prefix = sanitize_ident(&self.crate_name);
        for spec in specs {
            let tag = if spec.val_param.is_some() {
                if spec.key_is_string { "String_i64" } else { "i64_i64" }
            } else if spec.key_is_string {
                "String"
            } else {
                "i64"
            };
            let owner_export = format!("{}_{tag}", spec.export_name);
            let drop_sym = self.alloc_c_sym(sym_with_mod(&prefix, &spec.mod_path, Some(&owner_export), "drop"));
            let mut def = format!(
                "// Concrete monomorphization of `{}` as `{}`\n",
                spec.export_name, spec.rust_ty_path
            );
            let _ = writeln!(def, "extern \"c\" fn {drop_sym}(ptr: MutPtr<u8>)");
            let _ = writeln!(def, "@linear\npub struct {} {{ raw: MutPtr<u8> }}", spec.slime_name);
            let _ = writeln!(def, "impl {} {{", spec.slime_name);
            let _ = writeln!(def, "    pub fn as_ptr(self) -> MutPtr<u8> {{ self.raw }}");
            let _ = writeln!(def, "    pub fn close(take self) {{");
            let _ = writeln!(def, "        let {} {{ raw }} = self", spec.slime_name);
            let _ = writeln!(def, "        {drop_sym}(raw)");
            let _ = writeln!(def, "    }}");
            let _ = writeln!(def, "}}");
            self.emitted_struct_defs.push(def);
            self.emitted_shims.push(format!(
                "#[no_mangle] pub extern \"C\" fn {drop_sym}(ptr: *mut core::ffi::c_void) {{\n    if !ptr.is_null() {{ let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(ptr as *mut {})); }})); }}\n}}",
                spec.rust_ty_path
            ));
            self.audit_symbols.push(AuditSymbol {
                name: drop_sym,
                params: vec![AuditParam {
                    name: "ptr".to_owned(),
                    ty: "MutPtr<u8>".to_owned(),
                    pointer_kind: Some(PointerKind::MutPtr),
                }],
                ret_ty: "()".to_owned(),
                ret_pointer_kind: None,
                raw_ptr_count: 1,
                has_mut_ptr: true,
                has_callback: false,
                capability: Some("RustFfi".to_owned()),
                fidelity: AuditFidelity::BoundaryTainted,
                reason: "drops monomorphized Eq+Hash collection handle via MutPtr".to_owned(),
            });
            self.report.wrapped_handles += 1;

            self.map_set_active = Some(MapSetMonoContext {
                orig_key: spec.orig_key.clone(),
                synth_key: spec.synth_key.clone(),
                slime_name: spec.slime_name.clone(),
                key_param: spec.key_param.clone(),
                val_param: spec.val_param.clone(),
            });

            let impls = self.crates[spec.orig_key.crate_idx]
                .index
                .get(&spec.orig_key.id)
                .and_then(|it| it.get("inner"))
                .and_then(|i| i.get("struct"))
                .and_then(|s| s.get("impls"))
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();

            let key_ty = if spec.key_is_string {
                MappedType::OwnedString
            } else {
                MappedType::Scalar { slime: "i64".to_owned(), rust: "i64".to_owned() }
            };
            let query_ty = if spec.key_is_string {
                MappedType::Str
            } else {
                MappedType::Scalar { slime: "i64".to_owned(), rust: "i64".to_owned() }
            };
            let self_ty = MappedType::Handle {
                slime: spec.slime_name.clone(),
                key: Some(spec.synth_key.clone()),
            };
            let mut seen_methods = BTreeSet::new();

            for iid in impls {
                let doc = &self.crates[spec.orig_key.crate_idx];
                let Some(imp) = iid
                    .as_id()
                    .and_then(|id| doc.index.get(&id))
                    .and_then(|it| it.get("inner"))
                    .and_then(|i| i.get("impl"))
                    .cloned()
                else {
                    continue;
                };
                if imp.get("trait").is_some_and(|t| !matches!(t, Json::Null))
                    || imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false)
                    || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
                    || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
                {
                    continue;
                }
                let for_matches = imp
                    .get("for")
                    .and_then(|f| f.get("resolved_path"))
                    .is_some_and(|rp| {
                        self.map_set_active
                            .as_ref()
                            .and_then(|mc| mc.resolve_self_struct(spec.orig_key.crate_idx, rp))
                            .is_some()
                    });
                if !for_matches
                    || !check_map_set_impl_predicates(
                        &self.crates[spec.orig_key.crate_idx],
                        imp.get("generics"),
                        &spec.key_param,
                        spec.val_param.as_deref(),
                        &spec.defaulted_params,
                    )
                {
                    continue;
                }
                let items = imp.get("items").and_then(Json::as_array).cloned().unwrap_or_default();
                for mid in items {
                    let doc = &self.crates[spec.orig_key.crate_idx];
                    let Some(m_item) = mid.as_id().and_then(|id| doc.index.get(&id)) else {
                        continue;
                    };
                    if !is_public(m_item) || is_doc_hidden(m_item) {
                        continue;
                    }
                    let Some(mname) = m_item.get("name").and_then(Json::as_str).map(str::to_owned) else {
                        continue;
                    };
                    if seen_methods.contains(&mname) {
                        continue;
                    }
                    let Some(f) = m_item.get("inner").and_then(|i| i.get("function")).cloned() else {
                        continue;
                    };
                    if f.get("header").and_then(|h| h.get("is_unsafe")).and_then(Json::as_bool).unwrap_or(false)
                        || f.get("header").and_then(|h| h.get("is_async")).and_then(Json::as_bool).unwrap_or(false)
                    {
                        continue;
                    }
                    let Some(query_param) = map_set_method_query_param(
                        doc,
                        f.get("generics"),
                        &spec.key_param,
                        &spec.defaulted_params,
                    ) else {
                        continue;
                    };
                    let Some(sig) = f.get("sig") else { continue };
                    if sig.get("is_c_variadic").and_then(Json::as_bool).unwrap_or(false) {
                        continue;
                    }
                    let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
                        continue;
                    };
                    let mut subst = BTreeMap::new();
                    subst.insert("Self".to_owned(), self_ty.clone());
                    subst.insert(spec.key_param.clone(), key_ty.clone());
                    if let Some(vp) = &spec.val_param {
                        subst.insert(vp.clone(), MappedType::Scalar { slime: "i64".to_owned(), rust: "i64".to_owned() });
                    }
                    if let Some(qp) = query_param {
                        subst.insert(qp, query_ty.clone());
                    }
                    let mut params = Vec::new();
                    let mut ok = true;
                    for (idx, entry) in inputs.iter().enumerate() {
                        let Some(pair) = entry.as_array() else {
                            ok = false;
                            break;
                        };
                        if pair.len() != 2 {
                            ok = false;
                            break;
                        }
                        let pname = pair[0].as_str().unwrap_or("arg");
                        let Ok((mt, pass)) = self.map_param_type_with_subst(
                            spec.orig_key.crate_idx,
                            &pair[1],
                            None,
                            Some(&subst),
                        ) else {
                            ok = false;
                            break;
                        };
                        params.push(ParamSpec {
                            name: sanitize_param_ident(pname, idx),
                            ty: mt,
                            pass,
                        });
                    }
                    if !ok {
                        continue;
                    }
                    let ret = match sig.get("output") {
                        None | Some(Json::Null) => MappedType::Unit,
                        Some(out_ty) => {
                            let Ok(mt) = self.map_type_with_subst(
                                spec.orig_key.crate_idx,
                                out_ty,
                                None,
                                true,
                                Some(&subst),
                                None,
                                0,
                            ) else {
                                continue;
                            };
                            mt
                        }
                    };
                    let target = format!("{}::{}", spec.rust_call_path, rust_ident(&mname));
                    let Ok(built) = self.build_shim_call(&target, &params, &ret, false, false) else {
                        continue;
                    };
                    let sym = self.alloc_c_sym(sym_with_mod(&prefix, &spec.mod_path, Some(&owner_export), &mname));
                    let slime_params = built
                        .c_params
                        .iter()
                        .map(|p| format!("{}: {}", p.name, p.slime_ty))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.emitted_fns
                        .push(format!("extern \"c\" fn {sym}({slime_params}) -> {}\n", built.slime_ret));
                    self.emitted_shims.push(built.rust_code.replace("__SYM__", &sym));
                    for h in &built.free_helpers {
                        self.used_free_helpers.insert(h.clone());
                    }
                    self.report.wrapped_methods += 1;
                    self.record_audit_symbol(
                        sym,
                        &built,
                        false,
                        "monomorphized Eq+Hash collection method shim with catch_unwind",
                    );
                    seen_methods.insert(mname);
                }
            }
            self.map_set_active = None;
        }
    }

    /// Attempts to monomorphize a safe generic free function either at concrete scalar types
    /// proven in `doc` (`trait.implementations`) or at `Vec<i64>` for `IntoIterator`-bounded fns.
    pub(super) fn try_emit_generic_free_fn_shims(
        &mut self,
        crate_idx: usize,
        name: &str,
        f: &Json,
        mod_path: &[String],
    ) -> usize {
        if has_hrtb(f.get("generics")) {
            return 0;
        }
        let Some(tparams) = collect_fn_type_params(f.get("generics")) else {
            return 0;
        };
        if !(tparams.len() == 1 || tparams.len() == 2) {
            return 0;
        }
        let Some(sig) = f.get("sig") else { return 0 };
        if sig.get("is_c_variadic").and_then(Json::as_bool).unwrap_or(false) {
            return 0;
        }
        let emitted = self.try_emit_scalar_generic_fn(crate_idx, name, f, sig, &tparams, mod_path);
        if emitted > 0 {
            return emitted;
        }
        self.try_emit_into_iter_generic_fn(crate_idx, name, f, sig, &tparams, mod_path)
    }

    fn try_emit_scalar_generic_fn(
        &mut self,
        crate_idx: usize,
        name: &str,
        f: &Json,
        sig: &Json,
        tparams: &[String],
        mod_path: &[String],
    ) -> usize {
        if !all_where_predicates_target(f.get("generics"), tparams) {
            return 0;
        }
        let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
            return 0;
        };
        let doc = &self.crates[crate_idx];
        let mut param_bounds = Vec::with_capacity(tparams.len());
        for tp in tparams {
            let Some(bs) = collect_param_bounds(f.get("generics"), tp) else {
                return 0;
            };
            // Require at least one crate-defined trait bound proven via `trait.implementations`
            // so unbounded `<T>` and std-only `<T: Display>` keep emitting `R_BIND_GENERIC_FN`.
            let has_crate_trait_bound = bs.iter().any(|b| {
                b.get("trait_bound")
                    .and_then(|tb| tb.get("trait"))
                    .and_then(|t| t.get("id"))
                    .and_then(Json::as_id)
                    .is_some_and(|tid| !is_allowed_scalar_bound(doc, &tid) && doc.index.contains_key(&tid))
            });
            if !has_crate_trait_bound {
                return 0;
            }
            param_bounds.push(bs);
        }
        let candidates: Vec<Vec<&'static str>> = if tparams.len() == 1 {
            ONE_PARAM_SCALARS
                .iter()
                .map(|&(s, _)| vec![s])
                .collect()
        } else {
            TWO_PARAM_SCALAR_PAIRS
                .iter()
                .map(|&(a, b)| vec![a, b])
                .collect()
        };
        let prefix = sanitize_ident(&self.crate_name);
        let base_path = rust_item_path(&prefix, mod_path, None, name);
        let mut emitted = 0usize;
        for cand in candidates {
            let ok_bounds = cand.iter().enumerate().all(|(i, scalar)| {
                param_bounds[i]
                    .iter()
                    .all(|b| scalar_satisfies_bound(doc, b, scalar))
            });
            if !ok_bounds {
                continue;
            }
            let mut subst = BTreeMap::new();
            for (i, tp) in tparams.iter().enumerate() {
                subst.insert(
                    tp.clone(),
                    MappedType::Scalar {
                        slime: cand[i].to_owned(),
                        rust: cand[i].to_owned(),
                    },
                );
            }
            let Some((params, ret)) = self.map_fn_sig_with_subst(crate_idx, inputs, sig.get("output"), &subst) else {
                continue;
            };
            let target = format!("{base_path}::<{}>", cand.join(", "));
            let Ok(built) = self.build_shim_call(&target, &params, &ret, false, false) else {
                continue;
            };
            let suffix = cand.join("_");
            let sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, None, &format!("{name}_{suffix}")));
            let slime_params = built
                .c_params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.slime_ty))
                .collect::<Vec<_>>()
                .join(", ");
            self.emitted_fns
                .push(format!("extern \"c\" fn {sym}({slime_params}) -> {}\n", built.slime_ret));
            self.emitted_shims.push(built.rust_code.replace("__SYM__", &sym));
            for h in &built.free_helpers {
                self.used_free_helpers.insert(h.clone());
            }
            self.report.wrapped_functions += 1;
            self.record_audit_symbol(
                sym,
                &built,
                false,
                "monomorphized generic free function at rustdoc-proven scalar type(s)",
            );
            emitted += 1;
        }
        emitted
    }

    fn try_emit_into_iter_generic_fn(
        &mut self,
        crate_idx: usize,
        name: &str,
        f: &Json,
        sig: &Json,
        tparams: &[String],
        mod_path: &[String],
    ) -> usize {
        let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
            return 0;
        };
        let doc = &self.crates[crate_idx];
        for tp in tparams {
            let Some(bs) = collect_param_bounds(f.get("generics"), tp) else {
                return 0;
            };
            let mut has_into_iter = false;
            for b in bs {
                if let Some(tid) = b
                    .get("trait_bound")
                    .and_then(|tb| tb.get("trait"))
                    .and_then(|t| t.get("id"))
                    .and_then(Json::as_id)
                {
                    if is_std_item(doc, &tid, STD_INTO_ITERATOR) {
                        has_into_iter = true;
                    } else if !is_marker_bound(doc, &tid) {
                        return 0;
                    }
                } else {
                    return 0;
                }
            }
            if !has_into_iter {
                return 0;
            }
        }
        if let Some(preds) = f
            .get("generics")
            .and_then(|g| g.get("where_predicates"))
            .and_then(Json::as_array)
        {
            for pr in preds {
                let Some(bp) = pr.get("bound_predicate") else {
                    return 0;
                };
                if bp
                    .get("generic_params")
                    .and_then(Json::as_array)
                    .is_some_and(|gp| !gp.is_empty())
                {
                    return 0;
                }
                let Some(bty) = bp.get("type") else { return 0 };
                let is_tp = tparams.iter().any(|tp| is_generic_param(bty, tp));
                let is_item = tparams.iter().any(|tp| is_assoc_item_of(bty, tp));
                if !is_tp && !is_item {
                    return 0;
                }
                let Some(bs) = bp.get("bounds").and_then(Json::as_array) else {
                    return 0;
                };
                for b in bs {
                    let Some(tr) = b.get("trait_bound").and_then(|tb| tb.get("trait")) else {
                        return 0;
                    };
                    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
                        return 0;
                    };
                    if is_tp {
                        if !is_std_item(doc, &tid, STD_INTO_ITERATOR) && !is_marker_bound(doc, &tid) {
                            return 0;
                        }
                    } else if !is_allowed_scalar_bound(doc, &tid) {
                        return 0;
                    } else if is_std_item(doc, &tid, STD_PARTIAL_EQ) {
                        let ok_arg = tr
                            .get("args")
                            .and_then(|a| a.get("angle_bracketed"))
                            .and_then(|ab| ab.get("args"))
                            .and_then(Json::as_array)
                            .map_or(true, |args| {
                                args.is_empty()
                                    || (args.len() == 1
                                        && args[0].get("type").is_some_and(|t| {
                                            tparams.iter().any(|tp| is_assoc_item_of(t, tp))
                                        }))
                            });
                        if !ok_arg {
                            return 0;
                        }
                    }
                }
            }
        }
        let vec_i64 = MappedType::Vec {
            elem: Box::new(MappedType::Scalar {
                slime: "i64".to_owned(),
                rust: "i64".to_owned(),
            }),
        };
        let mut subst = BTreeMap::new();
        for tp in tparams {
            subst.insert(tp.clone(), vec_i64.clone());
        }
        let Some((params, ret)) = self.map_fn_sig_with_subst(crate_idx, inputs, sig.get("output"), &subst) else {
            return 0;
        };
        let prefix = sanitize_ident(&self.crate_name);
        let base_path = rust_item_path(&prefix, mod_path, None, name);
        let tf = vec!["Vec<i64>"; tparams.len()].join(", ");
        let target = format!("{base_path}::<{tf}>");
        let Ok(built) = self.build_shim_call(&target, &params, &ret, false, false) else {
            return 0;
        };
        let sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, None, &format!("{name}_vec_i64")));
        let slime_params = built
            .c_params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.slime_ty))
            .collect::<Vec<_>>()
            .join(", ");
        self.emitted_fns
            .push(format!("extern \"c\" fn {sym}({slime_params}) -> {}\n", built.slime_ret));
        self.emitted_shims.push(built.rust_code.replace("__SYM__", &sym));
        for h in &built.free_helpers {
            self.used_free_helpers.insert(h.clone());
        }
        self.report.wrapped_functions += 1;
        self.record_audit_symbol(
            sym,
            &built,
            false,
            "monomorphized IntoIterator generic free function at Vec<i64>",
        );
        1
    }

    fn map_fn_sig_with_subst(
        &self,
        crate_idx: usize,
        inputs: &[Json],
        output: Option<&Json>,
        subst: &BTreeMap<String, MappedType>,
    ) -> Option<(Vec<ParamSpec>, MappedType)> {
        let mut params = Vec::with_capacity(inputs.len());
        for (idx, entry) in inputs.iter().enumerate() {
            let pair = entry.as_array()?;
            if pair.len() != 2 {
                return None;
            }
            let pname = pair[0].as_str().unwrap_or("arg");
            let (mt, pass) = self
                .map_param_type_with_subst(crate_idx, &pair[1], None, Some(subst))
                .ok()?;
            params.push(ParamSpec {
                name: sanitize_param_ident(pname, idx),
                ty: mt,
                pass,
            });
        }
        let ret = match output {
            None | Some(Json::Null) => MappedType::Unit,
            Some(out_ty) => self
                .map_type_with_subst(crate_idx, out_ty, None, true, Some(subst), None, 0)
                .ok()?,
        };
        Some((params, ret))
    }

    /// Emits safe provided `&self -> &[u8]` methods on a trait (even an `unsafe trait`)
    /// for concrete scalar types proven in `doc` (`trait.implementations` + `where Self: B`).
    /// Calling a safe method on a type that already implements the trait needs zero `unsafe`.
    pub(super) fn emit_safe_scalar_bytes_trait_methods(
        &mut self,
        trait_key: &ItemKey,
        export_name: &str,
        t: &Json,
        mod_path: &[String],
    ) -> usize {
        let Some(trait_rust_path) = self.item_rust_paths.get(trait_key).cloned() else {
            return 0;
        };
        let doc = &self.crates[trait_key.crate_idx];
        let Some(trait_id) = doc.index.get(&trait_key.id).map(|_| trait_key.id.as_str()) else {
            return 0;
        };
        let trait_scalars = trait_scalar_impls(doc, trait_id);
        if trait_scalars.is_empty() {
            return 0;
        }
        let Some(items) = t.get("items").and_then(Json::as_array) else {
            return 0;
        };
        let prefix = sanitize_ident(&self.crate_name);
        let mut emitted = 0usize;
        for tid in items {
            let doc = &self.crates[trait_key.crate_idx];
            let Some(mi) = tid.as_id().and_then(|id| doc.index.get(&id)) else {
                continue;
            };
            if is_doc_hidden(mi) {
                continue;
            }
            let Some(mname) = mi.get("name").and_then(Json::as_str).map(str::to_owned) else {
                continue;
            };
            let Some(f) = mi.get("inner").and_then(|i| i.get("function")) else {
                continue;
            };
            if !f.get("has_body").and_then(Json::as_bool).unwrap_or(false)
                || f.get("header").and_then(|h| h.get("is_unsafe")).and_then(Json::as_bool).unwrap_or(false)
                || f.get("header").and_then(|h| h.get("is_async")).and_then(Json::as_bool).unwrap_or(false)
                || has_generic_type_params(f.get("generics"))
                || has_hrtb(f.get("generics"))
                || has_const_generic_params(f.get("generics"))
            {
                continue;
            }
            let Some(sig) = f.get("sig") else { continue };
            let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
                continue;
            };
            if inputs.len() != 1
                || inputs[0]
                    .as_array()
                    .and_then(|p| p.get(1))
                    .map_or(true, |ty| !is_shared_self_ref(ty))
                || sig.get("output").map_or(true, |o| !is_shared_byte_slice(o))
            {
                continue;
            }
            let Some(self_bounds) = collect_param_bounds(f.get("generics"), "Self") else {
                continue;
            };
            if !all_where_predicates_target(f.get("generics"), &["Self".to_owned()]) {
                continue;
            }
            for &scalar in SAFE_BYTES_SCALARS {
                if !trait_scalars.contains(scalar) {
                    continue;
                }
                if !self_bounds
                    .iter()
                    .all(|b| is_std_item(doc, b.get("trait_bound").and_then(|tb| tb.get("trait")).and_then(|tr| tr.get("id")).and_then(Json::as_id).unwrap_or_default().as_str(), STD_SIZED) || scalar_satisfies_bound(doc, b, scalar))
                {
                    continue;
                }
                let owner_tag = format!("{export_name}_{scalar}");
                let sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(&owner_tag), &mname));
                let free_sym = FreeHelper::Bytes.symbol(&prefix);
                let rust_code = format!(
                    "#[no_mangle] pub extern \"C\" fn {sym}(self_val: {scalar}, out_len: *mut usize, out_status: *mut i32) -> *mut u8 {{\n    if out_len.is_null() || out_status.is_null() {{ return core::ptr::null_mut(); }}\n    match catch_unwind(AssertUnwindSafe(|| (<{scalar} as {trait_rust_path}>::{}(&self_val)).to_vec())) {{\n        Ok(v) => {{\n            let len = v.len();\n            let ptr = if len == 0 {{ core::ptr::null_mut() }} else {{ Box::into_raw(v.into_boxed_slice()) as *mut u8 }};\n            unsafe {{ *out_len = len; *out_status = SLIME_ABI_OK; }}\n            ptr\n        }}\n        Err(_) => {{ unsafe {{ *out_len = 0; *out_status = SLIME_ABI_ERR_PANIC; }} core::ptr::null_mut() }}\n    }}\n}}",
                    rust_ident(&mname)
                );
                self.emitted_fns.push(format!(
                    "extern \"c\" fn {sym}(self_val: {scalar}, out_len: MutPtr<usize>, out_status: MutPtr<i32>) -> MutPtr<u8>\n"
                ));
                self.emitted_shims.push(rust_code);
                self.used_free_helpers.insert(FreeHelper::Bytes);
                self.report.wrapped_trait_methods += 1;
                self.audit_symbols.push(AuditSymbol {
                    name: sym,
                    params: vec![
                        AuditParam {
                            name: "self_val".to_owned(),
                            ty: scalar.to_owned(),
                            pointer_kind: None,
                        },
                        AuditParam {
                            name: "out_len".to_owned(),
                            ty: "MutPtr<usize>".to_owned(),
                            pointer_kind: Some(PointerKind::MutPtr),
                        },
                        AuditParam {
                            name: "out_status".to_owned(),
                            ty: "MutPtr<i32>".to_owned(),
                            pointer_kind: Some(PointerKind::MutPtr),
                        },
                    ],
                    ret_ty: "MutPtr<u8>".to_owned(),
                    ret_pointer_kind: Some(PointerKind::MutPtr),
                    raw_ptr_count: 3,
                    has_mut_ptr: true,
                    has_callback: false,
                    capability: Some("RustFfi".to_owned()),
                    fidelity: AuditFidelity::BoundaryTainted,
                    reason: format!("safe scalar &self->&[u8] trait method shim (free via {free_sym})"),
                });
                emitted += 1;
            }
        }
        emitted
    }
}
