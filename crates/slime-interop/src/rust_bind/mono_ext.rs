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
    STD_COPY, STD_EQ, STD_HASH,
};
use super::traits::{STD_CLONE, STD_DEFAULT, STD_PARTIAL_EQ, STD_SIZED};
use super::*;

const STD_INTO_ITERATOR: &[&[&str]] = &[
    &["core", "iter", "traits", "collect", "IntoIterator"],
    &["core", "iter", "IntoIterator"],
    &["std", "iter", "traits", "collect", "IntoIterator"],
    &["std", "iter", "IntoIterator"],
];
const STD_ALLOCATOR: &[&[&str]] = &[
    &["core", "alloc", "Allocator"],
    &["alloc", "alloc", "Allocator"],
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
    pub default_types: Vec<(String, Json)>,
    pub key_is_string: bool,
}

pub(super) struct MapSetMonoContext {
    pub orig_key: ItemKey,
    pub synth_key: ItemKey,
    pub slime_name: String,
    pub key_param: String,
    pub val_param: Option<String>,
    pub default_types: Vec<(String, Json)>,
    pub impl_default_slots: Vec<Option<String>>,
}

#[derive(Clone, Copy)]
enum MapSetBoundKind {
    KeyString,
    CopyValue,
    DefaultParam,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefaultBound {
    Static,
    Sized,
    Send,
    Sync,
    Unpin,
    Copy,
    Clone,
    Debug,
    Display,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    BuildHasher,
    Allocator,
}

impl DefaultBound {
    fn is_auto(self) -> bool {
        matches!(self, Self::Send | Self::Sync | Self::Unpin)
    }

    fn is_std_random_state_bound(self) -> bool {
        matches!(
            self,
            Self::Static
                | Self::Sized
                | Self::Send
                | Self::Sync
                | Self::Unpin
                | Self::Clone
                | Self::Debug
                | Self::Default
                | Self::BuildHasher
        )
    }

    fn is_std_global_bound(self) -> bool {
        matches!(
            self,
            Self::Static
                | Self::Sized
                | Self::Send
                | Self::Sync
                | Self::Unpin
                | Self::Copy
                | Self::Clone
                | Self::Debug
                | Self::Default
                | Self::Allocator
        )
    }
}

fn classify_trait_id(doc: &CrateDoc, tid: &str) -> Option<DefaultBound> {
    if is_std_item(doc, tid, STD_SIZED) {
        Some(DefaultBound::Sized)
    } else if is_std_item(doc, tid, super::traits::STD_SEND) {
        Some(DefaultBound::Send)
    } else if is_std_item(doc, tid, super::traits::STD_SYNC) {
        Some(DefaultBound::Sync)
    } else if is_std_item(doc, tid, super::traits::STD_UNPIN) {
        Some(DefaultBound::Unpin)
    } else if is_std_item(doc, tid, STD_COPY) {
        Some(DefaultBound::Copy)
    } else if is_std_item(doc, tid, STD_CLONE) {
        Some(DefaultBound::Clone)
    } else if is_std_item(doc, tid, super::traits::STD_DEBUG) {
        Some(DefaultBound::Debug)
    } else if is_std_item(doc, tid, super::traits::STD_DISPLAY) {
        Some(DefaultBound::Display)
    } else if is_std_item(doc, tid, STD_DEFAULT) {
        Some(DefaultBound::Default)
    } else if is_std_item(doc, tid, STD_PARTIAL_EQ) {
        Some(DefaultBound::PartialEq)
    } else if is_std_item(doc, tid, STD_EQ) {
        Some(DefaultBound::Eq)
    } else if is_std_item(doc, tid, super::mono::STD_PARTIAL_ORD) {
        Some(DefaultBound::PartialOrd)
    } else if is_std_item(doc, tid, super::traits::STD_ORD) {
        Some(DefaultBound::Ord)
    } else if is_std_item(doc, tid, STD_HASH) {
        Some(DefaultBound::Hash)
    } else if is_build_hasher_bound(doc, tid) {
        Some(DefaultBound::BuildHasher)
    } else if is_allocator_bound(doc, tid) {
        Some(DefaultBound::Allocator)
    } else {
        None
    }
}

fn classify_default_bound(doc: &CrateDoc, b: &Json) -> Option<DefaultBound> {
    if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
        return (outlives == "'static").then_some(DefaultBound::Static);
    }
    let tb = b.get("trait_bound")?;
    if !is_plain_trait_bound(tb) {
        return None;
    }
    let tr = tb.get("trait")?;
    if !has_no_trait_args(tr) {
        return None;
    }
    let tid = tr.get("id").and_then(Json::as_id)?;
    classify_trait_id(doc, &tid)
}

fn doc_path_segments<'a>(doc: &'a CrateDoc, id: &str) -> Option<(&'a str, Vec<&'a str>)> {
    let entry = doc.paths.as_ref()?.get(id)?;
    let cid = entry.get("crate_id").and_then(Json::as_id)?;
    let ext = doc.external_crates.get(&cid)?.as_str();
    let segs = entry
        .get("path")?
        .as_array()?
        .iter()
        .filter_map(Json::as_str)
        .collect::<Vec<_>>();
    (!segs.is_empty()).then_some((ext, segs))
}

fn known_std_default_satisfies(doc: &CrateDoc, id: &str, bound: DefaultBound) -> bool {
    let Some((ext, segs)) = doc_path_segments(doc, id) else {
        return false;
    };
    if !matches!(ext, "core" | "alloc" | "std") {
        return false;
    }
    match segs.as_slice() {
        ["std", "collections", "hash_map", "RandomState"]
        | ["std", "hash", "RandomState"]
        | ["std", "hash", "random", "RandomState"] => bound.is_std_random_state_bound(),
        ["core", "alloc", "Global"]
        | ["alloc", "alloc", "Global"]
        | ["std", "alloc", "Global"] => bound.is_std_global_bound(),
        _ => false,
    }
}

fn chase_use_id(doc: &CrateDoc, start: String) -> Option<&str> {
    let mut tid = start;
    let mut seen = BTreeSet::new();
    while let Some(it) = doc.index.get(&tid) {
        if !seen.insert(tid.clone()) {
            return None;
        }
        if let Some(next) = it
            .get("inner")
            .and_then(|i| i.get("use"))
            .and_then(|u| u.get("id"))
            .and_then(Json::as_id)
        {
            tid = next;
            continue;
        }
        break;
    }
    doc.index.get_key_value(&tid).map(|(k, _)| k.as_str())
}

fn find_child_in_module<'a>(
    doc: &'a CrateDoc,
    mod_id: &str,
    seg: &str,
    visited: &mut BTreeSet<String>,
) -> Option<&'a str> {
    if !visited.insert(mod_id.to_owned()) {
        return None;
    }
    let items = doc
        .index
        .get(mod_id)?
        .get("inner")?
        .get("module")?
        .get("items")?
        .as_array()?;
    let mut glob_mods = Vec::new();
    for id_val in items {
        let Some(cid) = id_val.as_id() else { continue };
        let Some(child) = doc.index.get(&cid) else { continue };
        if !is_public(child) || is_doc_hidden(child) {
            continue;
        }
        if child.get("name").and_then(Json::as_str) == Some(seg) {
            return chase_use_id(doc, cid);
        }
        if let Some(use_obj) = child.get("inner").and_then(|i| i.get("use")) {
            if use_obj.get("is_glob").and_then(Json::as_bool).unwrap_or(false) {
                if let Some(gid) = use_obj.get("id").and_then(Json::as_id) {
                    glob_mods.push(gid);
                }
            } else if use_obj.get("name").and_then(Json::as_str) == Some(seg) {
                if let Some(tid) = use_obj.get("id").and_then(Json::as_id) {
                    return chase_use_id(doc, tid);
                }
            }
        }
    }
    for gid in glob_mods {
        let Some(target_mod_id) = chase_use_id(doc, gid) else { continue };
        if let Some(found) = find_child_in_module(doc, target_mod_id, seg, visited) {
            return Some(found);
        }
    }
    None
}

fn find_item_by_def_path<'a>(doc: &'a CrateDoc, segs: &[&str]) -> Option<(&'a str, &'a Json)> {
    let paths = doc.paths.as_ref()?;
    for (id, entry) in paths {
        if entry.get("crate_id").and_then(Json::as_id).as_deref() != Some("0") {
            continue;
        }
        let matches = entry
            .get("path")
            .and_then(Json::as_array)
            .is_some_and(|ps| {
                ps.len() == segs.len()
                    && ps.iter().zip(segs).all(|(p, &s)| p.as_str() == Some(s))
            });
        if matches {
            if let Some((k, v)) = doc.index.get_key_value(id) {
                return Some((k.as_str(), v));
            }
        }
    }
    None
}

fn find_item_by_mod_path<'a>(doc: &'a CrateDoc, segs: &[&str]) -> Option<(&'a str, &'a Json)> {
    let mut cur_id = doc.root_id.as_str();
    for &seg in segs.iter().skip(1) {
        let mut visited = BTreeSet::new();
        cur_id = find_child_in_module(doc, cur_id, seg, &mut visited)?;
    }
    doc.index.get_key_value(cur_id).map(|(k, v)| (k.as_str(), v))
}

fn has_no_lifetime_params(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)
        .map_or(true, |ps| {
            !ps.iter()
                .any(|p| p.get("kind").and_then(|k| k.get("lifetime")).is_some())
        })
}

fn item_satisfies_default_bound(
    doc: &CrateDoc,
    item: &Json,
    bound: DefaultBound,
) -> bool {
    let inner = match item.get("inner") {
        Some(i) => i,
        None => return false,
    };
    let (kind_obj, is_struct) = if let Some(s) = inner.get("struct") {
        (s, true)
    } else if let Some(e) = inner.get("enum") {
        (e, false)
    } else if let Some(u) = inner.get("union") {
        (u, false)
    } else {
        return false;
    };
    if bound == DefaultBound::Static {
        return has_no_lifetime_params(kind_obj.get("generics"));
    }
    let has_generic_params = kind_obj
        .get("generics")
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)
        .is_some_and(|ps| {
            ps.iter().any(|p| {
                !p.get("kind")
                    .and_then(|k| k.get("type"))
                    .and_then(|t| t.get("is_synthetic"))
                    .and_then(Json::as_bool)
                    .unwrap_or(false)
            })
        });
    if has_generic_params {
        return false;
    }
    if bound == DefaultBound::Sized {
        return !is_struct || !is_unsized_struct(&doc.index, kind_obj);
    }
    let Some(impls) = kind_obj.get("impls").and_then(Json::as_array) else {
        return false;
    };
    for iid in impls {
        let Some(imp_item) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
            continue;
        };
        if is_doc_hidden(imp_item) {
            continue;
        }
        let Some(imp) = imp_item.get("inner").and_then(|i| i.get("impl")) else {
            continue;
        };
        if imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
            || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
        {
            continue;
        }
        if imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false) && !bound.is_auto() {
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
        let for_has_args = imp
            .get("for")
            .and_then(|f| f.get("resolved_path"))
            .and_then(|rp| rp.get("args"))
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|ab| ab.get("args"))
            .and_then(Json::as_array)
            .is_some_and(|args| !args.is_empty());
        if for_has_args {
            continue;
        }
        let Some(tid) = imp
            .get("trait")
            .and_then(|t| t.get("id"))
            .and_then(Json::as_id)
        else {
            continue;
        };
        if classify_trait_id(doc, &tid) == Some(bound) {
            return true;
        }
    }
    false
}

/// Statically proves that a struct's concrete default type argument satisfies `bound`.
/// Follows local and loaded-dependency `type_alias` definitions (bounded depth) and fails
/// closed whenever the default type lives outside `doc.index` / loaded `crates` and is not
/// a canonical `std`/`core`/`alloc` default type.
fn default_ty_satisfies_bound(
    doc: &CrateDoc,
    crates: &[CrateDoc],
    dep_by_name: &HashMap<String, usize>,
    default_ty: &Json,
    bound: DefaultBound,
    depth: usize,
) -> bool {
    if depth >= 8 {
        return false;
    }
    let Some(rp) = default_ty.get("resolved_path") else {
        return false;
    };
    let has_args = rp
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
    let Some(id) = rp.get("id").and_then(Json::as_id) else {
        return false;
    };
    if let Some(item) = doc.index.get(&id) {
        if let Some(alias_ty) = item
            .get("inner")
            .and_then(|i| i.get("type_alias"))
            .and_then(|ta| ta.get("type"))
        {
            return default_ty_satisfies_bound(doc, crates, dep_by_name, alias_ty, bound, depth + 1);
        }
        return item_satisfies_default_bound(doc, item, bound);
    }
    if known_std_default_satisfies(doc, &id, bound) {
        return true;
    }
    let Some((ext, segs)) = doc_path_segments(doc, &id) else {
        return false;
    };
    let Some(&dep_idx) = dep_by_name.get(&sanitize_crate_key(ext)) else {
        return false;
    };
    let dep_doc = &crates[dep_idx];
    let Some((_, dep_item)) = find_item_by_def_path(dep_doc, &segs)
        .or_else(|| find_item_by_mod_path(dep_doc, &segs))
    else {
        return false;
    };
    if let Some(alias_ty) = dep_item
        .get("inner")
        .and_then(|i| i.get("type_alias"))
        .and_then(|ta| ta.get("type"))
    {
        return default_ty_satisfies_bound(
            dep_doc,
            crates,
            dep_by_name,
            alias_ty,
            bound,
            depth + 1,
        );
    }
    item_satisfies_default_bound(dep_doc, dep_item, bound)
}

pub(super) fn collect_eq_hash_default_ext_crates(doc: &CrateDoc, s: &Json, out: &mut BTreeSet<String>) {
    let Some(StructTypeParams { required, defaulted }) = struct_type_params_with_defaults(s.get("generics")) else {
        return;
    };
    if !(required.len() == 1 || required.len() == 2) || !impl_requires_eq_and_hash(doc, s, &required[0]) {
        return;
    }
    for (_, def_ty) in defaulted {
        if let Some(id) = def_ty.get("resolved_path").and_then(|rp| rp.get("id")).and_then(Json::as_id) {
            if let Some((ext, _)) = doc_path_segments(doc, &id) {
                if !is_stdlib_crate(ext) {
                    out.insert(ext.to_owned());
                }
            }
        }
    }
}

fn has_no_trait_args(tr: &Json) -> bool {
    let Some(args) = tr.get("args") else {
        return true;
    };
    if matches!(args, Json::Null) {
        return true;
    }
    let Some(ab) = args.get("angle_bracketed") else {
        return false;
    };
    ab.get("args")
        .and_then(Json::as_array)
        .map_or(true, Vec::is_empty)
        && ab
            .get("constraints")
            .and_then(Json::as_array)
            .map_or(true, Vec::is_empty)
}

fn is_plain_trait_bound(tb: &Json) -> bool {
    tb.get("generic_params")
        .and_then(Json::as_array)
        .map_or(true, Vec::is_empty)
        && tb
            .get("modifier")
            .and_then(Json::as_str)
            .map_or(true, |m| m == "none")
}

fn is_maybe_sized_bound(b: &Json) -> bool {
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    is_sized_bound(b)
        && tb
            .get("generic_params")
            .and_then(Json::as_array)
            .map_or(true, Vec::is_empty)
        && tb.get("modifier").and_then(Json::as_str) == Some("maybe")
}

fn json_eq_exact(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Null, Json::Null) => true,
        (Json::Bool(x), Json::Bool(y)) => x == y,
        (Json::Num(x), Json::Num(y)) => x == y,
        (Json::Str(x), Json::Str(y)) => x == y,
        (Json::Arr(x), Json::Arr(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq_exact(p, q))
        }
        (Json::Obj(x), Json::Obj(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq_exact(v, w)))
        }
        _ => false,
    }
}

fn rustdoc_args_eq(a: Option<&Json>, b: Option<&Json>) -> bool {
    fn norm(opt: Option<&Json>) -> Option<(&[Json], &[Json])> {
        let Some(v) = opt else {
            return Some((&[], &[]));
        };
        if matches!(v, Json::Null) {
            return Some((&[], &[]));
        }
        let ab = v.get("angle_bracketed")?;
        let args = ab.get("args").and_then(Json::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let csts = ab
            .get("constraints")
            .and_then(Json::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Some((args, csts))
    }
    let (Some((aa, ac)), Some((ba, bc))) = (norm(a), norm(b)) else {
        return false;
    };
    if aa.len() != ba.len() || ac.len() != bc.len() {
        return false;
    }
    let args_ok = aa.iter().zip(ba).all(|(x, y)| match (x.get("type"), y.get("type")) {
        (Some(xt), Some(yt)) => rustdoc_ty_eq(xt, yt),
        (None, None) => json_eq_exact(x, y),
        _ => false,
    });
    args_ok && ac.iter().zip(bc).all(|(x, y)| json_eq_exact(x, y))
}

fn rustdoc_ty_eq(a: &Json, b: &Json) -> bool {
    if let (Some(ar), Some(br)) = (a.get("resolved_path"), b.get("resolved_path")) {
        return ar.get("id").and_then(Json::as_id) == br.get("id").and_then(Json::as_id)
            && ar.get("id").is_some()
            && rustdoc_args_eq(ar.get("args"), br.get("args"));
    }
    if let (Some(ap), Some(bp)) = (a.get("primitive").and_then(Json::as_str), b.get("primitive").and_then(Json::as_str)) {
        return ap == bp;
    }
    if let (Some(ag), Some(bg)) = (a.get("generic").and_then(Json::as_str), b.get("generic").and_then(Json::as_str)) {
        return ag == bg;
    }
    if let (Some(at), Some(bt)) = (a.get("tuple").and_then(Json::as_array), b.get("tuple").and_then(Json::as_array)) {
        return at.len() == bt.len() && at.iter().zip(bt).all(|(x, y)| rustdoc_ty_eq(x, y));
    }
    if let (Some(as_), Some(bs)) = (a.get("slice"), b.get("slice")) {
        return rustdoc_ty_eq(as_, bs);
    }
    if let (Some(aa), Some(ba)) = (a.get("array"), b.get("array")) {
        return aa
            .get("len")
            .zip(ba.get("len"))
            .is_some_and(|(x, y)| json_eq_exact(x, y))
            && aa
                .get("type")
                .zip(ba.get("type"))
                .is_some_and(|(x, y)| rustdoc_ty_eq(x, y));
    }
    false
}

fn ty_contains_generic(ty: &Json, name: &str) -> bool {
    match ty {
        Json::Obj(m) => {
            if m.get("generic").and_then(Json::as_str) == Some(name) {
                return true;
            }
            m.values().any(|v| ty_contains_generic(v, name))
        }
        Json::Arr(a) => a.iter().any(|v| ty_contains_generic(v, name)),
        _ => false,
    }
}

fn is_shared_ref_to_generic(ty: &Json, name: &str) -> bool {
    let Some(br) = ty.get("borrowed_ref") else {
        return false;
    };
    !br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false)
        && br.get("type").is_some_and(|t| is_generic_param(t, name))
}

impl MapSetMonoContext {
    fn match_for_type(
        &self,
        crate_idx: usize,
        rp: &Json,
        imp_generics: Option<&Json>,
    ) -> Option<Vec<Option<String>>> {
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
        if args.len() < expected_req || args.len() > expected_req + self.default_types.len() {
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
        let mut declared_defaults = BTreeSet::new();
        if let Some(params) = imp_generics.and_then(|g| g.get("params")).and_then(Json::as_array) {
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
                let pname = p.get("name")?.as_str()?;
                if pname != self.key_param && self.val_param.as_deref() != Some(pname) {
                    declared_defaults.insert(pname.to_owned());
                }
            }
        }
        let mut seen_default_params = BTreeSet::new();
        let mut slots = vec![None; self.default_types.len()];
        for (idx, arg) in args[expected_req..].iter().enumerate() {
            let arg_ty = arg.get("type")?;
            if let Some(g) = arg_ty.get("generic").and_then(Json::as_str) {
                if declared_defaults.contains(g) && seen_default_params.insert(g.to_owned()) {
                    slots[idx] = Some(g.to_owned());
                    continue;
                }
                return None;
            }
            if !rustdoc_ty_eq(arg_ty, &self.default_types[idx].1) {
                return None;
            }
        }
        Some(slots)
    }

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
        if args.len() < expected_req || args.len() > expected_req + self.default_types.len() {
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
        for (idx, arg) in args[expected_req..].iter().enumerate() {
            let arg_ty = arg.get("type")?;
            let matches_slot = self
                .impl_default_slots
                .get(idx)
                .and_then(Option::as_deref)
                .is_some_and(|p| is_generic_param(arg_ty, p));
            if !matches_slot && !rustdoc_ty_eq(arg_ty, &self.default_types[idx].1) {
                return None;
            }
        }
        Some(MappedType::Handle {
            slime: self.slime_name.clone(),
            key: Some(self.synth_key.clone()),
        })
    }
}

struct StructTypeParams {
    required: Vec<String>,
    defaulted: Vec<(String, Json)>,
}

/// Partition non-synthetic generic params of a struct into required and defaulted type params.
/// Rejects lifetimes and const generics so `S::<K, V>` / `S::<K>` syntax stays exact.
fn struct_type_params_with_defaults(generics: Option<&Json>) -> Option<StructTypeParams> {
    let params = generics?.get("params")?.as_array()?;
    let mut required = Vec::new();
    let mut defaulted = Vec::new();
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
        if let Some(def_ty) = tp.get("default").filter(|d| !matches!(d, Json::Null)) {
            defaulted.push((name, def_ty.clone()));
        } else {
            if !defaulted.is_empty() {
                return None;
            }
            required.push(name);
        }
    }
    Some(StructTypeParams { required, defaulted })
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
        .and_then(Json::as_id)
        .is_some_and(|cid| {
            (cid == "0" && doc.name == "allocator_api2")
                || doc
                    .external_crates
                    .get(&cid)
                    .is_some_and(|n| n == "allocator_api2")
        });
    if !is_ext_alloc {
        return false;
    }
    entry
        .get("path")
        .and_then(Json::as_array)
        .is_some_and(|segs| {
            let names: Vec<&str> = segs.iter().filter_map(Json::as_str).collect();
            matches!(
                names.as_slice(),
                ["allocator_api2", "alloc", "Allocator"]
                    | ["allocator_api2", "stable", "alloc", "Allocator"]
            )
        })
}

fn is_equivalent_trait(doc: &CrateDoc, tr: &Json) -> bool {
    let path = tr.get("path").and_then(Json::as_str).unwrap_or("");
    if path == "Equivalent" || path.ends_with("::Equivalent") {
        if let Some(id) = tr.get("id").and_then(Json::as_id) {
            if let Some(entry) = doc.paths.as_ref().and_then(|pm| pm.get(&id)) {
                let is_eq_crate = entry
                    .get("crate_id")
                    .and_then(Json::as_id)
                    .and_then(|cid| doc.external_crates.get(&cid))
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
        let Some(imp_item) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
            continue;
        };
        if is_doc_hidden(imp_item) {
            continue;
        }
        let Some(imp) = imp_item.get("inner").and_then(|i| i.get("impl")) else {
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

#[derive(Clone, Copy)]
struct DefaultTypeEnv<'a> {
    doc: &'a CrateDoc,
    crates: &'a [CrateDoc],
    dep_by_name: &'a HashMap<String, usize>,
}

fn check_map_set_impl_predicates(
    env: DefaultTypeEnv<'_>,
    generics: Option<&Json>,
    key_param: &str,
    val_param: Option<&str>,
    key_is_string: bool,
    impl_default_tys: &BTreeMap<String, Json>,
) -> bool {
    let doc = env.doc;
    let bound_kind_for = |pname: &str| -> Option<MapSetBoundKind> {
        if pname == key_param {
            Some(if key_is_string {
                MapSetBoundKind::KeyString
            } else {
                MapSetBoundKind::CopyValue
            })
        } else if val_param == Some(pname) {
            Some(MapSetBoundKind::CopyValue)
        } else if impl_default_tys.contains_key(pname) {
            Some(MapSetBoundKind::DefaultParam)
        } else {
            None
        }
    };
    let bound_ok = |pname: &str, b: &Json, bkind: MapSetBoundKind| -> bool {
        if !map_set_bound_ok(doc, b, bkind) {
            return false;
        }
        if matches!(bkind, MapSetBoundKind::DefaultParam) {
            let Some(bound) = classify_default_bound(doc, b) else {
                return false;
            };
            let Some(def_ty) = impl_default_tys.get(pname) else {
                return false;
            };
            return default_ty_satisfies_bound(doc, env.crates, env.dep_by_name, def_ty, bound, 0);
        }
        true
    };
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
            let Some(bkind) = bound_kind_for(pname) else {
                return false;
            };
            let bs = tp.get("bounds").and_then(Json::as_array).map(Vec::as_slice).unwrap_or(&[]);
            for b in bs {
                if !bound_ok(pname, b, bkind) {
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
            let Some(bkind) = bound_kind_for(pname) else {
                return false;
            };
            let Some(bs) = bp.get("bounds").and_then(Json::as_array) else {
                return false;
            };
            if !bs.iter().all(|b| bound_ok(pname, b, bkind)) {
                return false;
            }
        }
    }
    true
}

fn map_set_bound_ok(doc: &CrateDoc, b: &Json, kind: MapSetBoundKind) -> bool {
    if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
        return outlives == "'static";
    }
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    if !is_plain_trait_bound(tb) {
        return false;
    }
    let Some(tr) = tb.get("trait") else {
        return false;
    };
    if !has_no_trait_args(tr) {
        return false;
    }
    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
        return false;
    };
    let is_copy = is_std_item(doc, &tid, STD_COPY);
    match kind {
        MapSetBoundKind::KeyString => !is_copy && is_allowed_scalar_bound(doc, &tid),
        MapSetBoundKind::CopyValue => is_allowed_scalar_bound(doc, &tid),
        MapSetBoundKind::DefaultParam => {
            (!is_copy && is_allowed_scalar_bound(doc, &tid))
                || is_build_hasher_bound(doc, &tid)
                || is_allocator_bound(doc, &tid)
                || is_marker_bound(doc, &tid)
        }
    }
}

/// Checks if a method's generic params represent at most one lookup param `Q`
/// bounded by `Equivalent<K>` or `K: Borrow<Q>` (and `?Sized` when substituting `str`),
/// used strictly as shared `&Q` input(s) and never in output position.
fn map_set_method_query_param(
    env: DefaultTypeEnv<'_>,
    generics: Option<&Json>,
    sig: &Json,
    key_param: &str,
    key_is_string: bool,
    impl_default_tys: &BTreeMap<String, Json>,
) -> Option<Option<String>> {
    let doc = env.doc;
    let Some(g) = generics else { return Some(None) };
    let mut query_param: Option<String> = None;
    let mut has_lookup_link = false;
    let mut has_maybe_sized = false;
    let mut has_explicit_sized = false;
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
                for b in bs {
                    if !check_query_bound(
                        doc,
                        b,
                        key_param,
                        key_is_string,
                        &mut has_lookup_link,
                        &mut has_maybe_sized,
                        &mut has_explicit_sized,
                    ) {
                        return None;
                    }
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
                for b in bs {
                    if !check_query_bound(
                        doc,
                        b,
                        key_param,
                        key_is_string,
                        &mut has_lookup_link,
                        &mut has_maybe_sized,
                        &mut has_explicit_sized,
                    ) {
                        return None;
                    }
                }
            } else if pname == key_param {
                let q = query_param.as_deref()?;
                let key_kind = if key_is_string {
                    MapSetBoundKind::KeyString
                } else {
                    MapSetBoundKind::CopyValue
                };
                for b in bs {
                    let tb = b.get("trait_bound")?;
                    if !is_plain_trait_bound(tb) {
                        return None;
                    }
                    let tr = tb.get("trait")?;
                    let tid = tr.get("id").and_then(Json::as_id)?;
                    if is_std_item(doc, &tid, STD_BORROW) {
                        let args = tr
                            .get("args")
                            .and_then(|a| a.get("angle_bracketed"))
                            .and_then(|ab| ab.get("args"))
                            .and_then(Json::as_array)?;
                        if args.len() != 1
                            || !args[0].get("type").is_some_and(|t| is_generic_param(t, q))
                        {
                            return None;
                        }
                        has_lookup_link = true;
                    } else if !map_set_bound_ok(doc, b, key_kind) {
                        return None;
                    }
                }
            } else {
                let def_ty = impl_default_tys.get(pname)?;
                if !bs.iter().all(|b| {
                    map_set_bound_ok(doc, b, MapSetBoundKind::DefaultParam)
                        && classify_default_bound(doc, b).is_some_and(|bound| {
                            default_ty_satisfies_bound(doc, env.crates, env.dep_by_name, def_ty, bound, 0)
                        })
                }) {
                    return None;
                }
            }
        }
    }
    if let Some(q) = query_param.as_deref() {
        if !has_lookup_link {
            return None;
        }
        if key_is_string && (!has_maybe_sized || has_explicit_sized) {
            return None;
        }
        let inputs = sig.get("inputs").and_then(Json::as_array)?;
        let mut used_as_shared_ref = false;
        for entry in inputs {
            let ty = entry.as_array().and_then(|p| p.get(1))?;
            if is_shared_ref_to_generic(ty, q) {
                used_as_shared_ref = true;
            } else if ty_contains_generic(ty, q) {
                return None;
            }
        }
        if !used_as_shared_ref {
            return None;
        }
        if sig.get("output").is_some_and(|o| ty_contains_generic(o, q)) {
            return None;
        }
    }
    Some(query_param)
}

fn check_query_bound(
    doc: &CrateDoc,
    b: &Json,
    key_param: &str,
    key_is_string: bool,
    has_lookup_link: &mut bool,
    has_maybe_sized: &mut bool,
    has_explicit_sized: &mut bool,
) -> bool {
    if is_maybe_sized_bound(b) {
        *has_maybe_sized = true;
        return true;
    }
    let Some(tb) = b.get("trait_bound") else {
        return false;
    };
    if !is_plain_trait_bound(tb) {
        return false;
    }
    if is_sized_bound(b) {
        *has_explicit_sized = true;
        return !key_is_string;
    }
    let Some(tr) = tb.get("trait") else {
        return false;
    };
    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
        return false;
    };
    if is_equivalent_trait(doc, tr) {
        let ok = tr
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|ab| ab.get("args"))
            .and_then(Json::as_array)
            .is_some_and(|args| {
                args.len() == 1
                    && args[0]
                        .get("type")
                        .is_some_and(|t| is_generic_param(t, key_param))
            });
        if ok {
            *has_lookup_link = true;
        }
        return ok;
    }
    if !has_no_trait_args(tr) {
        return false;
    }
    if key_is_string
        && (is_std_item(doc, &tid, STD_COPY)
            || is_std_item(doc, &tid, STD_CLONE)
            || is_std_item(doc, &tid, STD_DEFAULT))
    {
        return false;
    }
    is_allowed_scalar_bound(doc, &tid)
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
        let Some(imp_item) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
            continue;
        };
        if is_doc_hidden(imp_item) {
            continue;
        }
        let Some(imp) = imp_item.get("inner").and_then(|i| i.get("impl")) else {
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
            let Some(StructTypeParams { required: req, defaulted: default_types }) =
                struct_type_params_with_defaults(s.get("generics"))
            else {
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
                    default_types: default_types.clone(),
                    key_is_string,
                });
            }
        }
    }

    pub(super) fn emit_map_set_mono_structs(&mut self) {
        let specs = std::mem::take(&mut self.map_set_mono_structs);
        let prefix = sanitize_ident(&self.crate_name);
        for spec in specs {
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
            let mut pending_methods = Vec::new();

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
                let probe_ctx = MapSetMonoContext {
                    orig_key: spec.orig_key.clone(),
                    synth_key: spec.synth_key.clone(),
                    slime_name: spec.slime_name.clone(),
                    key_param: spec.key_param.clone(),
                    val_param: spec.val_param.clone(),
                    default_types: spec.default_types.clone(),
                    impl_default_slots: Vec::new(),
                };
                let Some(impl_default_slots) = imp
                    .get("for")
                    .and_then(|f| f.get("resolved_path"))
                    .and_then(|rp| probe_ctx.match_for_type(spec.orig_key.crate_idx, rp, imp.get("generics")))
                else {
                    continue;
                };
                let impl_default_tys: BTreeMap<String, Json> = impl_default_slots
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, slot)| {
                        slot.as_ref()
                            .map(|pname| (pname.clone(), spec.default_types[idx].1.clone()))
                    })
                    .collect();
                let env = DefaultTypeEnv {
                    doc: &self.crates[spec.orig_key.crate_idx],
                    crates: self.crates,
                    dep_by_name: self.dep_by_name,
                };
                if !check_map_set_impl_predicates(
                    env,
                    imp.get("generics"),
                    &spec.key_param,
                    spec.val_param.as_deref(),
                    spec.key_is_string,
                    &impl_default_tys,
                ) {
                    continue;
                }
                self.map_set_active = Some(MapSetMonoContext {
                    impl_default_slots,
                    ..probe_ctx
                });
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
                    let Some(sig) = f.get("sig") else { continue };
                    if sig.get("is_c_variadic").and_then(Json::as_bool).unwrap_or(false) {
                        continue;
                    }
                    let method_env = DefaultTypeEnv {
                        doc,
                        crates: self.crates,
                        dep_by_name: self.dep_by_name,
                    };
                    let Some(query_param) = map_set_method_query_param(
                        method_env,
                        f.get("generics"),
                        sig,
                        &spec.key_param,
                        spec.key_is_string,
                        &impl_default_tys,
                    ) else {
                        continue;
                    };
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
                    seen_methods.insert(mname.clone());
                    pending_methods.push((mname, built));
                }
                self.map_set_active = None;
            }
            if pending_methods.is_empty() {
                self.handle_ids.remove(&spec.synth_key);
                self.item_rust_paths.remove(&spec.synth_key);
                self.handles.remove(&spec.slime_name);
                continue;
            }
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

            for (mname, built) in pending_methods {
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
            }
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
        if f.get("header").and_then(|h| h.get("is_async")).and_then(Json::as_bool).unwrap_or(false)
            || has_hrtb(f.get("generics"))
        {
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

    fn is_into_iter_bound_for_vec_i64(doc: &CrateDoc, b: &Json) -> bool {
        let Some(tb) = b.get("trait_bound") else {
            return false;
        };
        if !is_plain_trait_bound(tb) {
            return false;
        }
        let Some(tr) = tb.get("trait") else {
            return false;
        };
        let Some(tid) = tr.get("id").and_then(Json::as_id) else {
            return false;
        };
        if !is_std_item(doc, &tid, STD_INTO_ITERATOR) {
            return false;
        }
        let Some(args) = tr.get("args") else {
            return true;
        };
        if matches!(args, Json::Null) {
            return true;
        }
        let Some(ab) = args.get("angle_bracketed") else {
            return false;
        };
        if ab
            .get("args")
            .and_then(Json::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            return false;
        }
        let Some(csts) = ab.get("constraints").and_then(Json::as_array) else {
            return true;
        };
        csts.iter().all(|c| {
            c.get("name").and_then(Json::as_str) == Some("Item")
                && c.get("args")
                    .and_then(|a| a.get("angle_bracketed"))
                    .and_then(|ab| ab.get("args"))
                    .and_then(Json::as_array)
                    .map_or(true, Vec::is_empty)
                && c.get("binding")
                    .and_then(|b| b.get("equality"))
                    .and_then(|eq| eq.get("type"))
                    .and_then(|t| t.get("primitive"))
                    .and_then(Json::as_str)
                    == Some("i64")
        })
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
                if Self::is_into_iter_bound_for_vec_i64(doc, &b) {
                    has_into_iter = true;
                } else if let Some(tb) = b.get("trait_bound") {
                    let Some(tid) = tb
                        .get("trait")
                        .and_then(|t| t.get("id"))
                        .and_then(Json::as_id)
                    else {
                        return 0;
                    };
                    if !is_plain_trait_bound(tb) || !is_marker_bound(doc, &tid) {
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
                    if is_tp {
                        if Self::is_into_iter_bound_for_vec_i64(doc, b) {
                            continue;
                        }
                        let Some(tb) = b.get("trait_bound") else {
                            return 0;
                        };
                        let Some(tid) = tb
                            .get("trait")
                            .and_then(|t| t.get("id"))
                            .and_then(Json::as_id)
                        else {
                            return 0;
                        };
                        if !is_plain_trait_bound(tb) || !is_marker_bound(doc, &tid) {
                            return 0;
                        }
                        continue;
                    }
                    let Some(tb) = b.get("trait_bound") else {
                        return 0;
                    };
                    if !is_plain_trait_bound(tb) {
                        return 0;
                    }
                    let Some(tr) = tb.get("trait") else {
                        return 0;
                    };
                    let Some(tid) = tr.get("id").and_then(Json::as_id) else {
                        return 0;
                    };
                    if !is_allowed_scalar_bound(doc, &tid) {
                        return 0;
                    }
                    if is_std_item(doc, &tid, STD_PARTIAL_EQ) {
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
        if has_any_non_synthetic_generic_params(t.get("generics"))
            || has_hrtb(t.get("generics"))
            || has_const_generic_params(t.get("generics"))
        {
            return 0;
        }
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
