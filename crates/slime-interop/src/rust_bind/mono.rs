//! Generic array-backed container monomorphization (e.g. `SmallVec<[u8; 16]>`,
//! `SmallVec<[i64; 8]>`) and concrete primitive/`str`/`String` trait-impl shims
//! (e.g. `quote::ToTokens` over `proc_macro2::TokenStream`) for `rust_bind`.

use super::traits::{STD_CLONE, STD_DEBUG, STD_DEFAULT, STD_DISPLAY, STD_ORD, STD_PARTIAL_EQ, STD_SEND, STD_SIZED, STD_SYNC, STD_UNPIN};
use super::*;

pub(super) const STD_COPY: &[&[&str]] = &[&["core", "marker", "Copy"], &["std", "marker", "Copy"]];
pub(super) const STD_EQ: &[&[&str]] = &[&["core", "cmp", "Eq"], &["std", "cmp", "Eq"]];
pub(super) const STD_PARTIAL_ORD: &[&[&str]] = &[
    &["core", "cmp", "PartialOrd"],
    &["std", "cmp", "PartialOrd"],
];
pub(super) const STD_HASH: &[&[&str]] = &[&["core", "hash", "Hash"], &["std", "hash", "Hash"]];

const MONO_TARGETS: &[(&str, &str, usize)] = &[("u8", "u8", 16), ("i64", "i64", 8)];

const PRIM_IMPLS: &[(&str, &str, &str)] = &[
    ("bool", "bool", "bool"),
    ("char", "u32", "char"),
    ("i8", "i8", "i8"),
    ("i16", "i16", "i16"),
    ("i32", "i32", "i32"),
    ("i64", "i64", "i64"),
    ("isize", "isize", "isize"),
    ("u8", "u8", "u8"),
    ("u16", "u16", "u16"),
    ("u32", "u32", "u32"),
    ("u64", "u64", "u64"),
    ("usize", "usize", "usize"),
    ("f32", "f32", "f32"),
    ("f64", "f64", "f64"),
];

pub(super) struct MonoStructSpec {
    pub orig_key: ItemKey,
    pub synth_key: ItemKey,
    pub mod_path: Vec<String>,
    pub export_name: String,
    pub slime_name: String,
    pub rust_ty_path: String,
    pub rust_call_path: String,
    pub param_name: String,
    pub elem_slime: &'static str,
    pub elem_rust: &'static str,
    pub array_len: usize,
}

pub(super) struct MonoContext {
    pub orig_key: ItemKey,
    pub synth_key: ItemKey,
    pub slime_name: String,
    pub param_name: String,
    pub elem_ty: MappedType,
}

impl MonoContext {
    pub(super) fn resolve_assoc_item(&self, ty: &Json) -> Option<MappedType> {
        let qp = ty.get("qualified_path")?;
        if qp.get("name").and_then(Json::as_str) != Some("Item") {
            return None;
        }
        let self_g = qp.get("self_type")?.get("generic").and_then(Json::as_str)?;
        if self_g == self.param_name {
            Some(self.elem_ty.clone())
        } else {
            None
        }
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
        if args.len() != 1 {
            return None;
        }
        let arg_g = args[0].get("type")?.get("generic").and_then(Json::as_str)?;
        if arg_g == self.param_name {
            Some(MappedType::Handle {
                slime: self.slime_name.clone(),
                key: Some(self.synth_key.clone()),
            })
        } else {
            None
        }
    }
}

/// Validates Cargo feature names against whitespace, duplicates, injection, and invalid CLI syntax.
pub fn validate_cargo_features(features: &[&str]) -> Result<(), RustBindError> {
    let mut seen = BTreeSet::new();
    for feat in features {
        let mut parts = feat.split('/');
        let first = parts.next().unwrap_or("");
        let second = parts.next();
        let has_extra_slash = parts.next().is_some();
        let segment_ok = |seg: &str| {
            !seg.is_empty()
                && seg.as_bytes()[0].is_ascii_alphanumeric()
                && !seg.ends_with('.')
                && !seg.contains("..")
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let valid_chars = !has_extra_slash
            && segment_ok(first)
            && second.map_or(true, segment_ok);
        if !valid_chars {
            return Err(RustBindError {
                message: format!("invalid Cargo feature name `{feat}`"),
            });
        }
        if !seen.insert(*feat) {
            return Err(RustBindError {
                message: format!("duplicate Cargo feature name `{feat}`"),
            });
        }
    }
    Ok(())
}

pub(super) fn collect_trait_ext_dep_crates(doc: &CrateDoc, deps: &mut BTreeSet<String>) {
    let Some(pmap) = &doc.paths else { return };
    for item in doc.index.values() {
        if !is_public(item) || is_doc_hidden(item) {
            continue;
        }
        let Some(t) = item.get("inner").and_then(|i| i.get("trait")) else {
            continue;
        };
        if has_any_non_synthetic_generic_params(t.get("generics"))
            || has_hrtb(t.get("generics"))
            || t.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false)
        {
            continue;
        }
        let Some(items) = t.get("items").and_then(Json::as_array) else {
            continue;
        };
        for iid in items {
            let Some(mi) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
                continue;
            };
            if is_doc_hidden(mi) {
                continue;
            }
            let Some(f) = mi.get("inner").and_then(|i| i.get("function")) else {
                continue;
            };
            let Some(sig) = f.get("sig") else { continue };
            if let Some(inputs) = sig.get("inputs").and_then(Json::as_array) {
                for pair in inputs.iter().filter_map(Json::as_array) {
                    if let Some(ty) = pair.get(1) {
                        collect_type_ext_crates(doc, pmap, ty, deps);
                    }
                }
            }
            if let Some(out) = sig.get("output") {
                collect_type_ext_crates(doc, pmap, out, deps);
            }
        }
    }
}

fn collect_type_ext_crates(
    doc: &CrateDoc,
    pmap: &HashMap<String, Json>,
    ty: &Json,
    deps: &mut BTreeSet<String>,
) {
    match ty {
        Json::Obj(m) => {
            if let Some(rp) = m.get("resolved_path") {
                if let Some(id) = rp.get("id").and_then(Json::as_id) {
                    if let Some(cid) = pmap
                        .get(&id)
                        .and_then(|p| p.get("crate_id"))
                        .and_then(Json::as_id)
                    {
                        if let Some(cname) = doc.external_crates.get(&cid) {
                            if !is_stdlib_crate(cname) {
                                deps.insert(cname.clone());
                            }
                        }
                    }
                }
                if let Some(args) = rp.get("args") {
                    collect_type_ext_crates(doc, pmap, args, deps);
                }
            } else {
                for v in m.values() {
                    collect_type_ext_crates(doc, pmap, v, deps);
                }
            }
        }
        Json::Arr(a) => {
            for v in a {
                collect_type_ext_crates(doc, pmap, v, deps);
            }
        }
        _ => {}
    }
}

pub(super) fn is_allowed_scalar_bound(doc: &CrateDoc, tid: &str) -> bool {
    is_std_item(doc, tid, STD_SIZED)
        || is_std_item(doc, tid, STD_SEND)
        || is_std_item(doc, tid, STD_SYNC)
        || is_std_item(doc, tid, STD_UNPIN)
        || is_std_item(doc, tid, STD_COPY)
        || is_std_item(doc, tid, STD_CLONE)
        || is_std_item(doc, tid, STD_DEBUG)
        || is_std_item(doc, tid, STD_DISPLAY)
        || is_std_item(doc, tid, STD_DEFAULT)
        || is_std_item(doc, tid, STD_PARTIAL_EQ)
        || is_std_item(doc, tid, STD_EQ)
        || is_std_item(doc, tid, STD_PARTIAL_ORD)
        || is_std_item(doc, tid, STD_ORD)
        || is_std_item(doc, tid, STD_HASH)
}

pub(super) fn is_marker_bound(doc: &CrateDoc, tid: &str) -> bool {
    is_std_item(doc, tid, STD_SIZED)
        || is_std_item(doc, tid, STD_SEND)
        || is_std_item(doc, tid, STD_SYNC)
        || is_std_item(doc, tid, STD_UNPIN)
}

pub(super) fn is_generic_param(ty: &Json, name: &str) -> bool {
    ty.get("generic").and_then(Json::as_str) == Some(name)
}

pub(super) fn is_assoc_item_of(ty: &Json, param_name: &str) -> bool {
    ty.get("qualified_path").is_some_and(|qp| {
        qp.get("name").and_then(Json::as_str) == Some("Item")
            && qp
                .get("self_type")
                .is_some_and(|st| is_generic_param(st, param_name))
    })
}

pub(super) fn is_sized_bound(b: &Json) -> bool {
    b.get("trait_bound")
        .and_then(|tb| tb.get("trait"))
        .and_then(|t| t.get("path"))
        .and_then(Json::as_str)
        .is_some_and(|p| p == "Sized" || p.ends_with("::Sized"))
}

fn has_non_self_sized_where_predicates(generics: Option<&Json>) -> bool {
    let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    else {
        return false;
    };
    preds.iter().any(|pr| {
        let Some(bp) = pr.get("bound_predicate") else {
            return true;
        };
        if bp
            .get("generic_params")
            .and_then(Json::as_array)
            .is_some_and(|gp| !gp.is_empty())
        {
            return true;
        }
        if !bp.get("type").is_some_and(|t| is_generic_param(t, "Self")) {
            return true;
        }
        bp.get("bounds")
            .and_then(Json::as_array)
            .map_or(true, |bs| bs.iter().any(|b| !is_sized_bound(b)))
    })
}

fn bounds_satisfied_by_scalar(doc: &CrateDoc, bounds: &[Json]) -> bool {
    for b in bounds {
        if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
            if outlives != "'static" {
                return false;
            }
            continue;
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
        let has_args = tr
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .is_some_and(|ab| {
                ab.get("args")
                    .and_then(Json::as_array)
                    .is_some_and(|a| !a.is_empty())
                    || ab
                        .get("constraints")
                        .and_then(Json::as_array)
                        .is_some_and(|c| !c.is_empty())
            });
        if has_args {
            return false;
        }
        let Some(tid) = tr.get("id").and_then(Json::as_id) else {
            return false;
        };
        if !is_allowed_scalar_bound(doc, &tid) {
            return false;
        }
    }
    true
}

fn has_self_sized_bound(generics: Option<&Json>) -> bool {
    let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    else {
        return false;
    };
    preds.iter().any(|pr| {
        let Some(bp) = pr.get("bound_predicate") else {
            return false;
        };
        if !bp.get("type").is_some_and(|t| is_generic_param(t, "Self")) {
            return false;
        }
        bp.get("bounds")
            .and_then(Json::as_array)
            .is_some_and(|bs| {
                bs.iter().any(|b| {
                    let is_maybe = b
                        .get("trait_bound")
                        .and_then(|tb| tb.get("modifier"))
                        .and_then(Json::as_str)
                        == Some("maybe");
                    !is_maybe && is_sized_bound(b)
                })
            })
    })
}

fn single_type_param_with_trait_bound(doc: &CrateDoc, generics: Option<&Json>) -> Option<(String, String)> {
    let params = generics?.get("params")?.as_array()?;
    let mut type_params = Vec::new();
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
        type_params.push((p.get("name")?.as_str()?.to_owned(), tp));
    }
    if type_params.len() != 1 {
        return None;
    }
    let (pname, tp) = type_params.pop()?;
    let mut bounds = tp.get("bounds").and_then(Json::as_array)?.clone();
    if let Some(preds) = generics?.get("where_predicates").and_then(Json::as_array) {
        for pr in preds {
            let bp = pr.get("bound_predicate")?;
            if !bp.get("type").is_some_and(|t| is_generic_param(t, &pname)) {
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
    let mut trait_id: Option<String> = None;
    for b in bounds {
        let tb = b.get("trait_bound")?;
        if tb
            .get("generic_params")
            .and_then(Json::as_array)
            .is_some_and(|gp| !gp.is_empty())
        {
            return None;
        }
        let tr = tb.get("trait")?;
        let tid = tr.get("id").and_then(Json::as_id)?;
        if is_marker_bound(doc, &tid) {
            continue;
        }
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
        if has_args || trait_id.is_some() {
            return None;
        }
        trait_id = Some(tid);
    }
    Some((pname, trait_id?))
}

fn array_impl_sizes_for_trait(doc: &CrateDoc, trait_id: &str) -> (BTreeSet<usize>, bool) {
    let mut sizes = BTreeSet::new();
    let mut any_const_len = false;
    let Some(t) = doc
        .index
        .get(trait_id)
        .and_then(|it| it.get("inner"))
        .and_then(|i| i.get("trait"))
    else {
        return (sizes, false);
    };
    let Some(impls) = t.get("implementations").and_then(Json::as_array) else {
        return (sizes, false);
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
        if imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(arr) = imp.get("for").and_then(|f| f.get("array")) else {
            continue;
        };
        let Some(elem_g) = arr
            .get("type")
            .and_then(|et| et.get("generic"))
            .and_then(Json::as_str)
        else {
            continue;
        };
        let Some(params) = imp
            .get("generics")
            .and_then(|g| g.get("params"))
            .and_then(Json::as_array)
        else {
            continue;
        };
        let mut has_const_n = false;
        let mut bad = false;
        for p in params {
            let Some(kind) = p.get("kind") else {
                bad = true;
                break;
            };
            if kind.get("lifetime").is_some() {
                bad = true;
                break;
            }
            if kind.get("const").is_some() {
                has_const_n = true;
            } else if let Some(tp) = kind.get("type") {
                if p.get("name").and_then(Json::as_str) != Some(elem_g) {
                    bad = true;
                    break;
                }
                let inline_bounds = tp
                    .get("bounds")
                    .and_then(Json::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if !bounds_satisfied_by_scalar(doc, inline_bounds) {
                    bad = true;
                    break;
                }
            }
        }
        if bad {
            continue;
        }
        // Reject any `where` predicate on `[T; N]` or unsatisfied bounds on `T`.
        let where_ok = imp
            .get("generics")
            .and_then(|g| g.get("where_predicates"))
            .and_then(Json::as_array)
            .map_or(true, |preds| {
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
                    if !bp.get("type").is_some_and(|t| is_generic_param(t, elem_g)) {
                        return false;
                    }
                    bp.get("bounds")
                        .and_then(Json::as_array)
                        .is_some_and(|bs| bounds_satisfied_by_scalar(doc, bs))
                })
            });
        if !where_ok {
            continue;
        }
        // Verify `type Item = T;` so substituting `A::Item` is exact.
        let item_is_elem = imp
            .get("items")
            .and_then(Json::as_array)
            .is_some_and(|items| {
                items.iter().any(|mid| {
                    let Some(mi) = mid.as_id().and_then(|id| doc.index.get(&id)) else {
                        return false;
                    };
                    mi.get("name").and_then(Json::as_str) == Some("Item")
                        && mi
                            .get("inner")
                            .and_then(|i| i.get("assoc_type"))
                            .and_then(|a| a.get("type"))
                            .is_some_and(|ty| is_generic_param(ty, elem_g))
                })
            });
        if !item_is_elem {
            continue;
        }
        let Some(len_str) = arr.get("len").and_then(Json::as_str) else {
            continue;
        };
        if let Ok(n) = len_str.parse::<usize>() {
            sizes.insert(n);
        } else if has_const_n {
            any_const_len = true;
        }
    }
    (sizes, any_const_len)
}

fn check_mono_where_predicates(
    doc: &CrateDoc,
    generics: Option<&Json>,
    param_name: &str,
    bound_trait_id: &str,
) -> bool {
    let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    else {
        return true;
    };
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
        let Some(bty) = bp.get("type") else {
            return false;
        };
        let is_param = is_generic_param(bty, param_name);
        let is_item = is_assoc_item_of(bty, param_name);
        if !is_param && !is_item {
            return false;
        }
        let Some(bs) = bp.get("bounds").and_then(Json::as_array) else {
            return false;
        };
        for b in bs {
            if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
                if outlives != "'static" {
                    return false;
                }
                continue;
            }
            let Some(tid) = b
                .get("trait_bound")
                .and_then(|tb| tb.get("trait"))
                .and_then(|t| t.get("id"))
                .and_then(Json::as_id)
            else {
                return false;
            };
            if is_param {
                if tid != bound_trait_id && !is_marker_bound(doc, &tid) {
                    return false;
                }
            } else if !is_allowed_scalar_bound(doc, &tid) {
                return false;
            }
        }
    }
    true
}

impl BindCtx<'_> {
    pub(super) fn discover_mono_structs(&mut self, top_items: &[CollectedItem]) {
        for entry in top_items {
            let doc = &self.crates[entry.key.crate_idx];
            let Some(item) = doc.index.get(&entry.key.id) else {
                continue;
            };
            let Some(s) = item.get("inner").and_then(|i| i.get("struct")) else {
                continue;
            };
            if is_unsized_struct(&doc.index, s) {
                continue;
            }
            let Some((param_name, bound_trait_id)) =
                single_type_param_with_trait_bound(doc, s.get("generics"))
            else {
                continue;
            };
            if !doc.index.contains_key(&bound_trait_id) {
                continue;
            }
            let (sizes, any_const_len) = array_impl_sizes_for_trait(doc, &bound_trait_id);
            let prefix = sanitize_ident(&self.crate_name);
            let base_rust = rust_item_path(&prefix, &entry.mod_path, None, &entry.export_name);
            for &(elem_slime, elem_rust, n) in MONO_TARGETS {
                if !any_const_len && !sizes.contains(&n) {
                    continue;
                }
                let synth_key = ItemKey {
                    crate_idx: entry.key.crate_idx,
                    id: format!("{}#mono#{elem_rust}#{n}", entry.key.id),
                };
                let raw_name = format!("{}_{elem_rust}_{n}", entry.export_name);
                let slime_name = self.alloc_slime_name(&synth_key, &entry.mod_path, &raw_name);
                let rust_ty_path = format!("{base_rust}<[{elem_rust}; {n}]>");
                let rust_call_path = format!("{base_rust}::<[{elem_rust}; {n}]>");
                self.item_rust_paths.insert(synth_key.clone(), rust_ty_path.clone());
                self.handle_ids.insert(synth_key.clone());
                self.handles.insert(slime_name.clone());
                self.mono_structs.push(MonoStructSpec {
                    orig_key: entry.key.clone(),
                    synth_key,
                    mod_path: entry.mod_path.clone(),
                    export_name: entry.export_name.clone(),
                    slime_name,
                    rust_ty_path,
                    rust_call_path,
                    param_name: param_name.clone(),
                    elem_slime,
                    elem_rust,
                    array_len: n,
                });
            }
        }
    }

    pub(super) fn emit_mono_structs(&mut self) {
        let specs = std::mem::take(&mut self.mono_structs);
        let prefix = sanitize_ident(&self.crate_name);
        for spec in specs {
            let doc = &self.crates[spec.orig_key.crate_idx];
            let Some(item) = doc.index.get(&spec.orig_key.id) else {
                continue;
            };
            let Some(s) = item.get("inner").and_then(|i| i.get("struct")) else {
                continue;
            };
            let Some((_, bound_trait_id)) =
                single_type_param_with_trait_bound(doc, s.get("generics"))
            else {
                continue;
            };
            let owner_export = format!("{}_{}_{}", spec.export_name, spec.elem_rust, spec.array_len);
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
                reason: "drops monomorphized generic Rust heap handle via MutPtr".to_owned(),
            });
            self.report.wrapped_handles += 1;

            self.mono_active = Some(MonoContext {
                orig_key: spec.orig_key.clone(),
                synth_key: spec.synth_key.clone(),
                slime_name: spec.slime_name.clone(),
                param_name: spec.param_name.clone(),
                elem_ty: MappedType::Scalar {
                    slime: spec.elem_slime.to_owned(),
                    rust: spec.elem_rust.to_owned(),
                },
            });

            let owner = OwnerInfo {
                export_name: &owner_export,
                slime_name: &spec.slime_name,
                key: &spec.synth_key,
            };
            let impls = s.get("impls").and_then(Json::as_array).cloned().unwrap_or_default();
            for iid in impls {
                let doc = &self.crates[spec.orig_key.crate_idx];
                let Some(imp) = iid
                    .as_id()
                    .and_then(|id| doc.index.get(&id))
                    .and_then(|it| it.get("inner"))
                    .and_then(|i| i.get("impl"))
                else {
                    continue;
                };
                if imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false)
                    || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
                    || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
                {
                    continue;
                }
                let Some((imp_param, imp_bound)) =
                    single_type_param_with_trait_bound(doc, imp.get("generics"))
                else {
                    continue;
                };
                if imp_param != spec.param_name || imp_bound != bound_trait_id {
                    continue;
                }
                let for_matches = imp
                    .get("for")
                    .and_then(|f| f.get("resolved_path"))
                    .is_some_and(|rp| {
                        self.mono_active
                            .as_ref()
                            .and_then(|mc| mc.resolve_self_struct(spec.orig_key.crate_idx, rp))
                            .is_some()
                    });
                if !for_matches
                    || !check_mono_where_predicates(
                        doc,
                        imp.get("generics"),
                        &spec.param_name,
                        &bound_trait_id,
                    )
                {
                    continue;
                }
                if let Some(tr) = imp.get("trait").and_then(Json::as_obj) {
                    if let Some(tid) = tr.get("id").and_then(Json::as_id) {
                        let tr_json = imp.get("trait").unwrap_or(&Json::Null).clone();
                        let imp_clone = imp.clone();
                        let _ = self.emit_mono_std_trait_impl_shim(
                            spec.orig_key.crate_idx,
                            &owner,
                            &tid,
                            &tr_json,
                            &spec.mod_path,
                            &imp_clone,
                        );
                    }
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
                    let Some(f) = m_item.get("inner").and_then(|i| i.get("function")).cloned() else {
                        continue;
                    };
                    if !check_mono_where_predicates(
                        doc,
                        f.get("generics"),
                        &spec.param_name,
                        &bound_trait_id,
                    ) {
                        continue;
                    }
                    let target = format!("{}::{}", spec.rust_call_path, rust_ident(&mname));
                    let _ = self.try_emit_function_impl(
                        spec.orig_key.crate_idx,
                        &mname,
                        Some(&owner),
                        &f,
                        &spec.mod_path,
                        Some(&target),
                        false,
                    );
                }
            }
            self.mono_active = None;
        }
    }

    fn emit_mono_std_trait_impl_shim(
        &mut self,
        crate_idx: usize,
        owner: &OwnerInfo<'_>,
        trait_id: &str,
        tr_obj: &Json,
        mod_path: &[String],
        _imp: &Json,
    ) -> bool {
        let doc = &self.crates[crate_idx];
        let Some(owner_path) = self.item_rust_paths.get(owner.key).cloned() else {
            return false;
        };
        let owner_ty = self.owner_mapped_type(owner);
        let prefix = sanitize_ident(&self.crate_name);
        let (tag, params, ret, expr_kind) = if is_std_item(doc, trait_id, STD_DISPLAY) {
            (
                "display",
                vec![ParamSpec { name: "self_val".to_owned(), ty: owner_ty, pass: PassMode::Ref }],
                MappedType::OwnedString,
                "display",
            )
        } else if is_std_item(doc, trait_id, STD_DEBUG) {
            (
                "debug",
                vec![ParamSpec { name: "self_val".to_owned(), ty: owner_ty, pass: PassMode::Ref }],
                MappedType::OwnedString,
                "debug",
            )
        } else if is_std_item(doc, trait_id, STD_DEFAULT) {
            ("default", Vec::new(), owner_ty, "default")
        } else if is_std_item(doc, trait_id, STD_CLONE) {
            (
                "clone",
                vec![ParamSpec { name: "self_val".to_owned(), ty: owner_ty.clone(), pass: PassMode::Ref }],
                owner_ty,
                "clone",
            )
        } else if is_std_item(doc, trait_id, STD_PARTIAL_EQ) {
            let rhs_ok = tr_obj
                .get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|ab| ab.get("args"))
                .and_then(Json::as_array)
                .map_or(true, |args| args.is_empty());
            if !rhs_ok {
                return false;
            }
            (
                "eq",
                vec![
                    ParamSpec { name: "self_val".to_owned(), ty: owner_ty.clone(), pass: PassMode::Ref },
                    ParamSpec { name: "other_val".to_owned(), ty: owner_ty, pass: PassMode::Ref },
                ],
                MappedType::Scalar { slime: "bool".to_owned(), rust: "bool".to_owned() },
                "eq",
            )
        } else if is_std_item(doc, trait_id, STD_ORD) {
            (
                "cmp",
                vec![
                    ParamSpec { name: "self_val".to_owned(), ty: owner_ty.clone(), pass: PassMode::Ref },
                    ParamSpec { name: "other_val".to_owned(), ty: owner_ty, pass: PassMode::Ref },
                ],
                MappedType::Scalar { slime: "i32".to_owned(), rust: "i32".to_owned() },
                "cmp",
            )
        } else {
            return false;
        };
        if !self.emitted_trait_impls.insert((owner.key.clone(), tag)) {
            return true;
        }
        let op = owner_path;
        let Ok(built) = self.build_shim_call_with_expr(&params, &ret, false, move |args| match expr_kind {
            "display" => format!("format!(\"{{}}\", {})", args[0]),
            "debug" => format!("format!(\"{{:?}}\", {})", args[0]),
            "default" => format!("<{op} as core::default::Default>::default()"),
            "clone" => format!("<{op} as core::clone::Clone>::clone({})", args[0]),
            "eq" => format!("<{op} as core::cmp::PartialEq>::eq({}, {})", args[0], args[1]),
            _ => format!(
                "match <{op} as core::cmp::Ord>::cmp({}, {}) {{ core::cmp::Ordering::Less => -1i32, core::cmp::Ordering::Equal => 0i32, core::cmp::Ordering::Greater => 1i32 }}",
                args[0], args[1]
            ),
        }) else {
            self.emitted_trait_impls.remove(&(owner.key.clone(), tag));
            return false;
        };
        let sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(owner.export_name), tag));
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
        self.report.wrapped_trait_methods += 1;
        self.record_audit_symbol(sym, &built, false, "monomorphized std trait impl shim with catch_unwind");
        true
    }

    /// Registers concrete non-generic external dependency structs referenced by public traits
    /// that have concrete primitive/`str`/`String` impls (e.g. `proc_macro2::TokenStream` in `quote::ToTokens`).
    pub(super) fn discover_ext_dep_handles(&mut self, top_items: &[CollectedItem]) {
        let mut candidates: Vec<(usize, String, String)> = Vec::new();
        for entry in top_items {
            let doc = &self.crates[entry.key.crate_idx];
            let Some(item) = doc.index.get(&entry.key.id) else {
                continue;
            };
            if !is_public(item) || is_doc_hidden(item) {
                continue;
            }
            let Some(t) = item.get("inner").and_then(|i| i.get("trait")) else {
                continue;
            };
            if has_any_non_synthetic_generic_params(t.get("generics"))
                || has_hrtb(t.get("generics"))
                || t.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false)
            {
                continue;
            }
            let Some(items) = t.get("items").and_then(Json::as_array) else {
                continue;
            };
            let trait_has_skip_item = items.iter().any(|iid| {
                iid.as_id()
                    .and_then(|id| doc.index.get(&id))
                    .and_then(|mi| mi.get("inner"))
                    .is_some_and(|minner| {
                        minner.get("assoc_type").is_some() || minner.get("assoc_const").is_some()
                    })
            });
            if trait_has_skip_item {
                continue;
            }
            let has_prim_impl = t
                .get("implementations")
                .and_then(Json::as_array)
                .is_some_and(|impls| {
                    impls.iter().any(|iid| {
                        let Some(imp) = iid
                            .as_id()
                            .and_then(|id| doc.index.get(&id))
                            .and_then(|it| it.get("inner"))
                            .and_then(|i| i.get("impl"))
                        else {
                            return false;
                        };
                        !has_any_non_synthetic_generic_params(imp.get("generics"))
                            && !has_non_self_sized_where_predicates(imp.get("generics"))
                            && !imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
                            && !imp.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false)
                            && primitive_impl_target(doc, imp.get("for")).is_some()
                    })
                });
            if !has_prim_impl {
                continue;
            }
            for iid in items {
                let Some(mi) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
                    continue;
                };
                if is_doc_hidden(mi) {
                    continue;
                }
                let Some(f) = mi.get("inner").and_then(|i| i.get("function")) else {
                    continue;
                };
                if has_any_non_synthetic_generic_params(f.get("generics"))
                    || has_hrtb(f.get("generics"))
                    || f.get("header")
                        .and_then(|h| h.get("is_unsafe"))
                        .and_then(Json::as_bool)
                        .unwrap_or(false)
                    || f.get("header")
                        .and_then(|h| h.get("is_async"))
                        .and_then(Json::as_bool)
                        .unwrap_or(false)
                {
                    continue;
                }
                let Some(sig) = f.get("sig") else { continue };
                if let Some(inputs) = sig.get("inputs").and_then(Json::as_array) {
                    for pair in inputs.iter().filter_map(Json::as_array) {
                        if let Some(ty) = pair.get(1) {
                            collect_direct_ext_struct_refs(doc, ty, &mut candidates, entry.key.crate_idx);
                        }
                    }
                }
                if let Some(out) = sig.get("output") {
                    collect_direct_ext_struct_refs(doc, out, &mut candidates, entry.key.crate_idx);
                }
            }
        }
        for (owner_crate_idx, ref_id, export_hint) in candidates {
            let Some(target_key) =
                resolve_target_id(self.crates, self.dep_by_name, owner_crate_idx, &ref_id)
            else {
                continue;
            };
            if target_key.crate_idx == 0 || self.item_slime_names.contains_key(&target_key) {
                continue;
            }
            let dep_doc = &self.crates[target_key.crate_idx];
            let Some(dep_item) = dep_doc.index.get(&target_key.id) else {
                continue;
            };
            if !is_public(dep_item) || is_doc_hidden(dep_item) {
                continue;
            }
            let Some(s) = dep_item.get("inner").and_then(|i| i.get("struct")) else {
                continue;
            };
            if has_any_non_synthetic_generic_params(s.get("generics"))
                || is_unsized_struct(&dep_doc.index, s)
            {
                continue;
            }
            let owner_doc = &self.crates[owner_crate_idx];
            let Some(segs) = owner_doc
                .paths
                .as_ref()
                .and_then(|m| m.get(&ref_id))
                .and_then(|p| p.get("path"))
                .and_then(Json::as_array)
                .and_then(|a| a.iter().map(Json::as_str).collect::<Option<Vec<_>>>())
            else {
                continue;
            };
            if segs.is_empty() || is_stdlib_crate(segs[0]) {
                continue;
            }
            let dep_ident = sanitize_crate_key(&dep_doc.name);
            let rust_path = std::iter::once(dep_ident.clone())
                .chain(segs[1..].iter().map(|seg| rust_ident(seg)))
                .collect::<Vec<_>>()
                .join("::");
            let dep_root = dep_doc.index.get(&dep_doc.root_id);
            let dep_opts = RustBindOptions::default();
            let dep_pkg = dep_root
                .map(|r| infer_cargo_package_name(&dep_opts, r, &dep_doc.name, &dep_doc.version))
                .unwrap_or_else(|| dep_doc.name.clone());
            self.used_ext_deps
                .entry(dep_ident)
                .or_insert_with(|| (dep_pkg, dep_doc.version.clone()));
            let slime_name = self.alloc_slime_name(&target_key, &[], &export_hint);
            self.item_rust_paths.insert(target_key.clone(), rust_path);
            self.handle_ids.insert(target_key.clone());
            self.handles.insert(slime_name);
            self.ext_handle_items.push(target_key);
        }
    }

    pub(super) fn emit_ext_dep_handles(&mut self) {
        let keys = std::mem::take(&mut self.ext_handle_items);
        let prefix = sanitize_ident(&self.crate_name);
        for key in keys {
            let Some(slime_name) = self.item_slime_names.get(&key).cloned() else {
                continue;
            };
            let Some(rust_ty) = self.item_rust_paths.get(&key).cloned() else {
                continue;
            };
            let drop_sym = self.alloc_c_sym(sym_with_mod(&prefix, &[], Some(&slime_name), "drop"));
            let mut def = format!("// External dependency handle `{rust_ty}`\n");
            let _ = writeln!(def, "extern \"c\" fn {drop_sym}(ptr: MutPtr<u8>)");
            let _ = writeln!(def, "@linear\npub struct {slime_name} {{ raw: MutPtr<u8> }}");
            let _ = writeln!(def, "impl {slime_name} {{");
            let _ = writeln!(def, "    pub fn as_ptr(self) -> MutPtr<u8> {{ self.raw }}");
            let _ = writeln!(def, "    pub fn close(take self) {{");
            let _ = writeln!(def, "        let {slime_name} {{ raw }} = self");
            let _ = writeln!(def, "        {drop_sym}(raw)");
            let _ = writeln!(def, "    }}");
            let _ = writeln!(def, "}}");
            self.emitted_struct_defs.push(def);
            self.emitted_shims.push(format!(
                "#[no_mangle] pub extern \"C\" fn {drop_sym}(ptr: *mut core::ffi::c_void) {{\n    if !ptr.is_null() {{ let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(ptr as *mut {rust_ty})); }})); }}\n}}"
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
                reason: "drops external dependency Rust heap handle via MutPtr".to_owned(),
            });
            self.report.wrapped_handles += 1;

            let impls = self.crates[key.crate_idx]
                .index
                .get(&key.id)
                .and_then(|it| it.get("inner"))
                .and_then(|i| i.get("struct"))
                .and_then(|s| s.get("impls"))
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            let owner = OwnerInfo {
                export_name: &slime_name,
                slime_name: &slime_name,
                key: &key,
            };
            for iid in impls {
                let doc = &self.crates[key.crate_idx];
                let Some(imp) = iid
                    .as_id()
                    .and_then(|id| doc.index.get(&id))
                    .and_then(|it| it.get("inner"))
                    .and_then(|i| i.get("impl"))
                    .cloned()
                else {
                    continue;
                };
                if imp.get("is_synthetic").and_then(Json::as_bool).unwrap_or(false)
                    || imp.get("blanket_impl").is_some_and(|v| !matches!(v, Json::Null))
                    || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
                {
                    continue;
                }
                let Some(tr_obj) = imp.get("trait").cloned() else {
                    continue;
                };
                let Some(tid) = tr_obj.get("id").and_then(Json::as_id) else {
                    continue;
                };
                let _ = self.emit_std_trait_impl_shim(key.crate_idx, &owner, &imp, &tid, &tr_obj, &[]);
            }
        }
    }

    pub(super) fn emit_primitive_trait_impl_shims(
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
        let Some(impls) = t.get("implementations").and_then(Json::as_array) else {
            return 0;
        };
        let Some(trait_items) = t.get("items").and_then(Json::as_array) else {
            return 0;
        };
        let mut provided_methods = Vec::new();
        for tid in trait_items {
            let Some(mi) = tid.as_id().and_then(|id| doc.index.get(&id)) else {
                continue;
            };
            if is_doc_hidden(mi) {
                continue;
            }
            let Some(mname) = mi.get("name").and_then(Json::as_str) else {
                continue;
            };
            let Some(f) = mi.get("inner").and_then(|i| i.get("function")) else {
                continue;
            };
            if f.get("has_body").and_then(Json::as_bool).unwrap_or(false) {
                provided_methods.push((mname.to_owned(), f.clone()));
            }
        }
        let prefix = sanitize_ident(&self.crate_name);
        let mut emitted = 0usize;
        let mut seen_methods = BTreeSet::new();
        for iid in impls {
            let doc = &self.crates[trait_key.crate_idx];
            let Some(imp) = iid
                .as_id()
                .and_then(|id| doc.index.get(&id))
                .and_then(|it| it.get("inner"))
                .and_then(|i| i.get("impl"))
            else {
                continue;
            };
            if has_any_non_synthetic_generic_params(imp.get("generics"))
                || has_non_self_sized_where_predicates(imp.get("generics"))
                || imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false)
                || imp.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false)
            {
                continue;
            }
            let Some((tag, self_ty, rust_self, is_sized)) =
                primitive_impl_target(doc, imp.get("for"))
            else {
                continue;
            };
            let mut methods: Vec<(String, Json)> = Vec::new();
            if let Some(items) = imp.get("items").and_then(Json::as_array) {
                for mid in items {
                    let Some(mi) = mid.as_id().and_then(|id| doc.index.get(&id)) else {
                        continue;
                    };
                    if is_doc_hidden(mi) {
                        continue;
                    }
                    let Some(mname) = mi.get("name").and_then(Json::as_str) else {
                        continue;
                    };
                    if let Some(f) = mi.get("inner").and_then(|i| i.get("function")) {
                        methods.push((mname.to_owned(), f.clone()));
                    }
                }
            }
            for (pm_name, pm_fn) in &provided_methods {
                if !methods.iter().any(|(n, _)| n == pm_name) {
                    methods.push((pm_name.clone(), pm_fn.clone()));
                }
            }
            for (mname, f) in methods {
                if !seen_methods.insert((tag, mname.clone())) {
                    continue;
                }
                if !is_sized && has_self_sized_bound(f.get("generics")) {
                    continue;
                }
                if has_any_non_synthetic_generic_params(f.get("generics"))
                    || has_non_self_sized_where_predicates(f.get("generics"))
                    || has_hrtb(f.get("generics"))
                    || f.get("header")
                        .and_then(|h| h.get("is_unsafe"))
                        .and_then(Json::as_bool)
                        .unwrap_or(false)
                    || f.get("header")
                        .and_then(|h| h.get("is_async"))
                        .and_then(Json::as_bool)
                        .unwrap_or(false)
                {
                    continue;
                }
                let Some(sig) = f.get("sig") else { continue };
                if sig.get("is_c_variadic").and_then(Json::as_bool).unwrap_or(false) {
                    continue;
                }
                let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
                    continue;
                };
                let mut subst = BTreeMap::new();
                subst.insert("Self".to_owned(), self_ty.clone());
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
                        trait_key.crate_idx,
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
                            trait_key.crate_idx,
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
                let target = format!("<{rust_self} as {trait_rust_path}>::{}", rust_ident(&mname));
                let Ok(built) = self.build_shim_call(&target, &params, &ret, false, false) else {
                    continue;
                };
                let owner_tag = format!("{export_name}_{tag}");
                let sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(&owner_tag), &mname));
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
                self.report.wrapped_trait_methods += 1;
                self.record_audit_symbol(
                    sym,
                    &built,
                    false,
                    "concrete primitive/str/String trait impl shim with catch_unwind",
                );
                emitted += 1;
            }
        }
        emitted
    }
}

fn collect_direct_ext_struct_refs(
    doc: &CrateDoc,
    ty: &Json,
    out: &mut Vec<(usize, String, String)>,
    crate_idx: usize,
) {
    if let Some(br) = ty.get("borrowed_ref") {
        if let Some(inner) = br.get("type") {
            collect_direct_ext_struct_refs(doc, inner, out, crate_idx);
        }
        return;
    }
    if let Some(rp) = ty.get("resolved_path") {
        if let Some(id) = rp.get("id").and_then(Json::as_id) {
            if !doc.index.contains_key(&id) {
                let short = rp
                    .get("path")
                    .and_then(Json::as_str)
                    .and_then(|p| p.rsplit("::").next())
                    .unwrap_or("ExtType");
                if !is_std_item(doc, &id, STD_STRING)
                    && !is_std_item(doc, &id, STD_VEC)
                    && !is_std_item(doc, &id, STD_OPTION)
                    && !is_std_item(doc, &id, STD_RESULT)
                {
                    out.push((crate_idx, id, short.to_owned()));
                }
            }
        }
    }
}

fn primitive_impl_target(
    doc: &CrateDoc,
    for_ty: Option<&Json>,
) -> Option<(&'static str, MappedType, &'static str, bool)> {
    let ty = for_ty?;
    if let Some(prim) = ty.get("primitive").and_then(Json::as_str) {
        if prim == "str" {
            return Some(("str", MappedType::Str, "str", false));
        }
        for &(p, slime, rust) in PRIM_IMPLS {
            if p == prim {
                return Some((
                    p,
                    MappedType::Scalar {
                        slime: slime.to_owned(),
                        rust: rust.to_owned(),
                    },
                    rust,
                    true,
                ));
            }
        }
        return None;
    }
    let id = ty.get("resolved_path")?.get("id")?.as_id()?;
    if is_std_item(doc, &id, STD_STRING) {
        return Some(("string", MappedType::OwnedString, "std::string::String", true));
    }
    None
}
