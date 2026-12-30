//! Trait-impl shims, object-safe trait-object vtable bridges, safe generic
//! monomorphization, and async `Send`/handle helpers for `rust_bind`.

use super::*;

pub(super) const STD_DEBUG: &[&[&str]] = &[
    &["core", "fmt", "Debug"],
    &["std", "fmt", "Debug"],
];
pub(super) const STD_DISPLAY: &[&[&str]] = &[
    &["core", "fmt", "Display"],
    &["std", "fmt", "Display"],
];
pub(super) const STD_DEFAULT: &[&[&str]] = &[
    &["core", "default", "Default"],
    &["std", "default", "Default"],
];
pub(super) const STD_CLONE: &[&[&str]] = &[
    &["core", "clone", "Clone"],
    &["std", "clone", "Clone"],
];
pub(super) const STD_PARTIAL_EQ: &[&[&str]] = &[
    &["core", "cmp", "PartialEq"],
    &["std", "cmp", "PartialEq"],
];
pub(super) const STD_ORD: &[&[&str]] = &[
    &["core", "cmp", "Ord"],
    &["std", "cmp", "Ord"],
];
pub(super) const STD_AS_REF: &[&[&str]] = &[
    &["core", "convert", "AsRef"],
    &["std", "convert", "AsRef"],
];
pub(super) const STD_INTO: &[&[&str]] = &[
    &["core", "convert", "Into"],
    &["std", "convert", "Into"],
];
pub(super) const STD_SIZED: &[&[&str]] = &[
    &["core", "marker", "Sized"],
    &["std", "marker", "Sized"],
];
pub(super) const STD_SEND: &[&[&str]] = &[
    &["core", "marker", "Send"],
    &["std", "marker", "Send"],
];
pub(super) const STD_SYNC: &[&[&str]] = &[
    &["core", "marker", "Sync"],
    &["std", "marker", "Sync"],
];
pub(super) const STD_UNPIN: &[&[&str]] = &[
    &["core", "marker", "Unpin"],
    &["std", "marker", "Unpin"],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConcreteMono {
    ByteSlice,
    ByteVec,
    StrSlice,
    OwnedString,
}

impl ConcreteMono {
    pub(super) fn mapped_type(self) -> MappedType {
        match self {
            ConcreteMono::ByteSlice => MappedType::Slice {
                elem: Box::new(MappedType::Scalar {
                    slime: "u8".to_owned(),
                    rust: "u8".to_owned(),
                }),
                mutable: false,
            },
            ConcreteMono::ByteVec => MappedType::Vec {
                elem: Box::new(MappedType::Scalar {
                    slime: "u8".to_owned(),
                    rust: "u8".to_owned(),
                }),
            },
            ConcreteMono::StrSlice => MappedType::Str,
            ConcreteMono::OwnedString => MappedType::OwnedString,
        }
    }

    pub(super) fn turbofish_rust(self) -> &'static str {
        match self {
            ConcreteMono::ByteSlice => "&[u8]",
            ConcreteMono::ByteVec => "Vec<u8>",
            ConcreteMono::StrSlice => "&str",
            ConcreteMono::OwnedString => "String",
        }
    }
}

pub(super) fn async_type_contains_handle(ty: &MappedType) -> bool {
    match ty {
        MappedType::Handle { .. } => true,
        MappedType::Option(inner) | MappedType::Future(inner) => async_type_contains_handle(inner),
        MappedType::Result(ok, err) => {
            async_type_contains_handle(ok) || async_type_contains_handle(err)
        }
        _ => false,
    }
}

fn is_primitive_u8(ty: &Json) -> bool {
    ty.get("primitive").and_then(Json::as_str) == Some("u8")
}

fn is_primitive_str(ty: &Json) -> bool {
    ty.get("primitive").and_then(Json::as_str) == Some("str")
}

fn is_byte_slice_type(ty: &Json) -> bool {
    ty.get("slice").is_some_and(is_primitive_u8)
}

fn first_type_arg(tb: &Json) -> Option<&Json> {
    tb.get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .and_then(|ab| ab.get("args"))
        .and_then(Json::as_array)
        .and_then(|a| a.first())
        .and_then(|a| a.get("type"))
}

fn pick_mono_for_bounds(doc: &CrateDoc, bounds: &[Json]) -> Option<ConcreteMono> {
    let mut need_static = false;
    let mut wants_bytes = false;
    let mut wants_str = false;
    let mut wants_string = false;
    let mut wants_display = false;
    for b in bounds {
        if let Some(outlives) = b.get("outlives").and_then(Json::as_str) {
            if outlives == "'static" {
                need_static = true;
                continue;
            }
            return None;
        }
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
        if is_std_item(doc, &tid, STD_SIZED)
            || is_std_item(doc, &tid, STD_SEND)
            || is_std_item(doc, &tid, STD_SYNC)
            || is_std_item(doc, &tid, STD_UNPIN)
            || is_std_item(doc, &tid, STD_DEBUG)
        {
            continue;
        }
        if is_std_item(doc, &tid, STD_AS_REF) {
            let arg = first_type_arg(tr)?;
            if is_byte_slice_type(arg) {
                wants_bytes = true;
                continue;
            }
            if is_primitive_str(arg) {
                wants_str = true;
                continue;
            }
            return None;
        }
        if is_std_item(doc, &tid, STD_INTO) {
            let arg = first_type_arg(tr)?;
            if arg
                .get("resolved_path")
                .and_then(|rp| rp.get("id"))
                .and_then(Json::as_id)
                .is_some_and(|id| is_std_item(doc, &id, STD_STRING))
            {
                wants_string = true;
                continue;
            }
            return None;
        }
        if is_std_item(doc, &tid, STD_DISPLAY) {
            wants_display = true;
            continue;
        }
        return None;
    }
    if wants_bytes && !wants_str && !wants_string && !wants_display {
        return Some(if need_static {
            ConcreteMono::ByteVec
        } else {
            ConcreteMono::ByteSlice
        });
    }
    if wants_str && !wants_bytes && !wants_string && !wants_display {
        return Some(if need_static {
            ConcreteMono::OwnedString
        } else {
            ConcreteMono::StrSlice
        });
    }
    if (wants_string || wants_display) && !wants_bytes {
        return Some(ConcreteMono::OwnedString);
    }
    None
}

fn collect_param_bounds(generics: Option<&Json>, param_name: &str, inline: &[Json]) -> Option<Vec<Json>> {
    let mut bounds: Vec<Json> = inline.to_vec();
    if let Some(preds) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
    {
        for pr in preds {
            let Some(bp) = pr.get("bound_predicate") else {
                // Reject eq/lifetime predicates involving generics conservatively.
                return None;
            };
            if bp.get("type").and_then(|t| t.get("generic")).and_then(Json::as_str)
                == Some(param_name)
            {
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
    }
    Some(bounds)
}

pub(super) fn try_monomorphize_generics(
    doc: &CrateDoc,
    generics: Option<&Json>,
) -> Option<(BTreeMap<String, MappedType>, Vec<String>)> {
    let params = generics
        .and_then(|g| g.get("params"))
        .and_then(Json::as_array)?;
    let mut subst = BTreeMap::new();
    let mut turbofish = Vec::new();
    let mut has_explicit = false;
    for p in params {
        let Some(kind) = p.get("kind") else { continue };
        let Some(ty_p) = kind.get("type") else {
            continue;
        };
        let is_synth = ty_p
            .get("is_synthetic")
            .and_then(Json::as_bool)
            .unwrap_or(false);
        let pname = p.get("name").and_then(Json::as_str)?;
        let inline = ty_p
            .get("bounds")
            .and_then(Json::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let bounds = collect_param_bounds(generics, pname, inline)?;
        let mono = pick_mono_for_bounds(doc, &bounds)?;
        subst.insert(pname.to_owned(), mono.mapped_type());
        if !is_synth {
            has_explicit = true;
            turbofish.push(mono.turbofish_rust().to_owned());
        }
    }
    if subst.is_empty() {
        return None;
    }
    // If any explicit type param exists, turbofish holds them in declaration order.
    let tf = if has_explicit { turbofish } else { Vec::new() };
    Some((subst, tf))
}

pub(super) fn try_resolve_impl_trait_param(doc: &CrateDoc, bounds: &[Json]) -> Option<MappedType> {
    let mono = pick_mono_for_bounds(doc, bounds)?;
    Some(mono.mapped_type())
}

fn has_where_predicates(generics: Option<&Json>) -> bool {
    generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Json::as_array)
        .is_some_and(|preds| !preds.is_empty())
}

fn json_mentions_self(v: &Json) -> bool {
    match v {
        Json::Obj(m) => {
            if m.get("generic").and_then(Json::as_str) == Some("Self") {
                return true;
            }
            m.values().any(json_mentions_self)
        }
        Json::Arr(a) => a.iter().any(json_mentions_self),
        _ => false,
    }
}

fn partial_eq_rhs_is_self(tr_obj: &Json, owner_key: &ItemKey, owner_id: &str) -> bool {
    let Some(args) = tr_obj
        .get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .and_then(|ab| ab.get("args"))
        .and_then(Json::as_array)
    else {
        return true;
    };
    if args.is_empty() {
        return true;
    }
    if args.len() != 1 {
        return false;
    }
    let Some(rhs) = args[0].get("type") else {
        return false;
    };
    if rhs.get("generic").and_then(Json::as_str) == Some("Self") {
        return true;
    }
    rhs.get("resolved_path")
        .and_then(|rp| rp.get("id"))
        .and_then(Json::as_id)
        .is_some_and(|id| id == owner_id || id == owner_key.id)
}

fn has_angle_or_const_args(tr_obj: &Json) -> bool {
    let Some(args) = tr_obj.get("args") else {
        return false;
    };
    if matches!(args, Json::Null) {
        return false;
    }
    if let Some(ab) = args.get("angle_bracketed") {
        let has_args = ab
            .get("args")
            .and_then(Json::as_array)
            .is_some_and(|a| !a.is_empty());
        let has_c = ab
            .get("constraints")
            .and_then(Json::as_array)
            .is_some_and(|a| !a.is_empty());
        return has_args || has_c;
    }
    true
}

impl BindCtx<'_> {
    pub(super) fn ensure_async_handles_send(&self, ty: &MappedType) -> Result<(), (&'static str, String)> {
        match ty {
            MappedType::Handle { key, slime } => {
                if let Some(k) = key {
                    if !self.handle_is_send(k) {
                        return Err((
                            R_BIND_EXTERN_TYPE,
                            format!("async handle return `{slime}` is not Send"),
                        ));
                    }
                }
                Ok(())
            }
            MappedType::Option(inner) | MappedType::Future(inner) => {
                self.ensure_async_handles_send(inner)
            }
            MappedType::Result(ok, err) => {
                self.ensure_async_handles_send(ok)?;
                self.ensure_async_handles_send(err)
            }
            _ => Ok(()),
        }
    }

    pub(super) fn handle_is_send(&self, key: &ItemKey) -> bool {
        let doc = &self.crates[key.crate_idx];
        let Some(item) = doc.index.get(&key.id) else {
            return false;
        };
        let impls = item
            .get("inner")
            .and_then(|i| {
                i.get("struct")
                    .and_then(|s| s.get("impls"))
                    .or_else(|| i.get("enum").and_then(|e| e.get("impls")))
            })
            .and_then(Json::as_array);
        let Some(impls) = impls else {
            return true;
        };
        !impls.iter().any(|iid| {
            let Some(imp) = iid
                .as_id()
                .and_then(|id| doc.index.get(&id))
                .and_then(|it| it.get("inner"))
                .and_then(|i| i.get("impl"))
            else {
                return false;
            };
            if !imp.get("is_negative").and_then(Json::as_bool).unwrap_or(false) {
                return false;
            }
            imp.get("trait")
                .and_then(|t| t.get("id"))
                .and_then(Json::as_id)
                .is_some_and(|tid| is_std_item(doc, &tid, STD_SEND))
        })
    }

    pub(super) fn owner_mapped_type(&self, owner: &OwnerInfo<'_>) -> MappedType {
        if self.value_struct_ids.contains(owner.key) {
            MappedType::ValueStruct {
                slime: owner.slime_name.to_owned(),
                key: Some(owner.key.clone()),
            }
        } else if self.enum_ids.contains(owner.key) {
            MappedType::Enum {
                slime: owner.slime_name.to_owned(),
                key: Some(owner.key.clone()),
            }
        } else {
            MappedType::Handle {
                slime: owner.slime_name.to_owned(),
                key: Some(owner.key.clone()),
            }
        }
    }

    pub(super) fn emit_std_trait_impl_shim(
        &mut self,
        crate_idx: usize,
        owner: &OwnerInfo<'_>,
        imp: &Json,
        trait_id: &str,
        tr_obj: &Json,
        mod_path: &[String],
    ) -> bool {
        if has_any_non_synthetic_generic_params(imp.get("generics")) {
            return false;
        }
        let doc = &self.crates[crate_idx];
        let owner_path = self
            .item_rust_paths
            .get(owner.key)
            .cloned()
            .unwrap_or_else(|| {
                let prefix = sanitize_ident(&self.crate_name);
                rust_item_path(&prefix, mod_path, None, owner.export_name)
            });
        let owner_ty = self.owner_mapped_type(owner);
        let prefix = sanitize_ident(&self.crate_name);

        let (tag, method_sym_name, params, ret, expr_kind) =
            if is_std_item(doc, trait_id, STD_DISPLAY) {
                (
                    "display",
                    "display",
                    vec![ParamSpec {
                        name: "self_val".to_owned(),
                        ty: owner_ty,
                        pass: PassMode::Ref,
                    }],
                    MappedType::OwnedString,
                    "display",
                )
            } else if is_std_item(doc, trait_id, STD_DEBUG) {
                (
                    "debug",
                    "debug",
                    vec![ParamSpec {
                        name: "self_val".to_owned(),
                        ty: owner_ty,
                        pass: PassMode::Ref,
                    }],
                    MappedType::OwnedString,
                    "debug",
                )
            } else if is_std_item(doc, trait_id, STD_DEFAULT) {
                ("default", "default", Vec::new(), owner_ty, "default")
            } else if is_std_item(doc, trait_id, STD_CLONE) {
                (
                    "clone",
                    "clone",
                    vec![ParamSpec {
                        name: "self_val".to_owned(),
                        ty: owner_ty.clone(),
                        pass: PassMode::Ref,
                    }],
                    owner_ty,
                    "clone",
                )
            } else if is_std_item(doc, trait_id, STD_PARTIAL_EQ) {
                if !partial_eq_rhs_is_self(tr_obj, owner.key, &owner.key.id) {
                    return false;
                }
                (
                    "eq",
                    "eq",
                    vec![
                        ParamSpec {
                            name: "self_val".to_owned(),
                            ty: owner_ty.clone(),
                            pass: PassMode::Ref,
                        },
                        ParamSpec {
                            name: "other_val".to_owned(),
                            ty: owner_ty,
                            pass: PassMode::Ref,
                        },
                    ],
                    MappedType::Scalar {
                        slime: "bool".to_owned(),
                        rust: "bool".to_owned(),
                    },
                    "eq",
                )
            } else if is_std_item(doc, trait_id, STD_ORD) {
                (
                    "cmp",
                    "cmp",
                    vec![
                        ParamSpec {
                            name: "self_val".to_owned(),
                            ty: owner_ty.clone(),
                            pass: PassMode::Ref,
                        },
                        ParamSpec {
                            name: "other_val".to_owned(),
                            ty: owner_ty,
                            pass: PassMode::Ref,
                        },
                    ],
                    MappedType::Scalar {
                        slime: "i32".to_owned(),
                        rust: "i32".to_owned(),
                    },
                    "cmp",
                )
            } else {
                return false;
            };

        if !self.emitted_trait_impls.insert((owner.key.clone(), tag)) {
            return true;
        }
        let op = owner_path.clone();
        let built = self.build_shim_call_with_expr(&params, &ret, false, move |args| match expr_kind {
            "display" => format!("format!(\"{{}}\", {})", args[0]),
            "debug" => format!("format!(\"{{:?}}\", {})", args[0]),
            "default" => format!("<{op} as core::default::Default>::default()"),
            "clone" => format!("<{op} as core::clone::Clone>::clone({})", args[0]),
            "eq" => format!("<{op} as core::cmp::PartialEq>::eq({}, {})", args[0], args[1]),
            _ => format!(
                "match <{op} as core::cmp::Ord>::cmp({}, {}) {{ core::cmp::Ordering::Less => -1i32, core::cmp::Ordering::Equal => 0i32, core::cmp::Ordering::Greater => 1i32 }}",
                args[0], args[1]
            ),
        });
        let Ok(built) = built else {
            self.emitted_trait_impls.remove(&(owner.key.clone(), tag));
            return false;
        };
        let raw_sym = sym_with_mod(&prefix, mod_path, Some(owner.export_name), method_sym_name);
        let sym = self.alloc_c_sym(raw_sym);
        let slime_params = built
            .c_params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.slime_ty))
            .collect::<Vec<_>>()
            .join(", ");
        let def = format!("extern \"c\" fn {sym}({slime_params}) -> {}\n", built.slime_ret);
        self.emitted_fns.push(def);
        self.emitted_shims.push(built.rust_code.replace("__SYM__", &sym));
        for h in &built.free_helpers {
            self.used_free_helpers.insert(h.clone());
        }
        self.report.wrapped_trait_methods += 1;
        self.record_audit_symbol(sym, &built, false, "concrete std trait impl shim with catch_unwind");
        true
    }

    pub(super) fn emit_concrete_trait_impl_shims(
        &mut self,
        crate_idx: usize,
        owner: &OwnerInfo<'_>,
        imp: &Json,
        trait_id: &str,
        tr_obj: &Json,
        mod_path: &[String],
    ) -> bool {
        if has_any_non_synthetic_generic_params(imp.get("generics"))
            || has_angle_or_const_args(tr_obj)
            || imp.get("is_unsafe").and_then(Json::as_bool).unwrap_or(false)
        {
            return false;
        }
        let trait_key = resolve_target_id(self.crates, self.dep_by_name, crate_idx, trait_id)
            .unwrap_or(ItemKey {
                crate_idx,
                id: trait_id.to_owned(),
            });
        let Some(trait_rust_path) = self.item_rust_paths.get(&trait_key).cloned() else {
            return false;
        };
        // Avoid duplicating trait methods if trait_key wasn't exported from root crate.
        let Some(items) = imp.get("items").and_then(Json::as_array) else {
            return false;
        };
        let index = &self.crates[crate_idx].index;
        let owner_path = self
            .item_rust_paths
            .get(owner.key)
            .cloned()
            .unwrap_or_else(|| {
                let prefix = sanitize_ident(&self.crate_name);
                rust_item_path(&prefix, mod_path, None, owner.export_name)
            });
        let mut emitted = false;
        for mid in items {
            let Some(m_id) = mid.as_id() else { continue };
            let Some(m_item) = index.get(&m_id) else { continue };
            let Some(mname) = m_item.get("name").and_then(Json::as_str) else {
                continue;
            };
            let Some(f) = m_item.get("inner").and_then(|i| i.get("function")) else {
                continue;
            };
            let target = format!("<{owner_path} as {trait_rust_path}>::{}", rust_ident(mname));
            if self.try_emit_function_impl(
                crate_idx,
                mname,
                Some(owner),
                f,
                mod_path,
                Some(&target),
                true,
            ) {
                emitted = true;
            }
        }
        emitted
    }

    pub(super) fn emit_trait_vtable_bridge(
        &mut self,
        key: &ItemKey,
        export_name: &str,
        t: &Json,
        mod_path: &[String],
    ) -> bool {
        let Some(trait_rust_path) = self.item_rust_paths.get(key).cloned() else {
            return false;
        };
        if t.get("is_dyn_compatible").and_then(Json::as_bool) == Some(false)
            || has_where_predicates(t.get("generics"))
            || t.get("bounds")
                .and_then(Json::as_array)
                .is_some_and(|b| !b.is_empty())
        {
            return false;
        }
        let doc = &self.crates[key.crate_idx];
        let Some(items) = t.get("items").and_then(Json::as_array) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }

        struct BridgeMethod {
            name: String,
            is_mut_self: bool,
            params: Vec<ParamSpec>,
            c_params: Vec<CAbiParam>,
            ret: MappedType,
            ret_out_params: Vec<CAbiParam>,
            ret_null_checks: Vec<String>,
            ret_writes: Vec<String>,
        }

        let mut methods = Vec::new();
        for iid in items {
            let Some(mi) = iid.as_id().and_then(|id| doc.index.get(&id)) else {
                return false;
            };
            let Some(f) = mi.get("inner").and_then(|i| i.get("function")) else {
                return false;
            };
            let Some(mname) = mi.get("name").and_then(Json::as_str) else {
                return false;
            };
            let header = f.get("header");
            if header
                .and_then(|h| h.get("is_unsafe"))
                .and_then(Json::as_bool)
                .unwrap_or(false)
                && !self.options.allow_unsafe
            {
                return false;
            }
            let has_any_generics = f
                .get("generics")
                .and_then(|g| g.get("params"))
                .and_then(Json::as_array)
                .is_some_and(|ps| !ps.is_empty());
            if header
                .and_then(|h| h.get("is_async"))
                .and_then(Json::as_bool)
                .unwrap_or(false)
                || has_any_generics
                || has_hrtb(f.get("generics"))
                || has_where_predicates(f.get("generics"))
            {
                return false;
            }
            let Some(sig) = f.get("sig") else {
                return false;
            };
            if sig
                .get("is_c_variadic")
                .and_then(Json::as_bool)
                .unwrap_or(false)
            {
                return false;
            }
            let Some(inputs) = sig.get("inputs").and_then(Json::as_array) else {
                return false;
            };
            let Some(first) = inputs.first().and_then(Json::as_array) else {
                return false;
            };
            if first.len() != 2 {
                return false;
            }
            let Some(br) = first[1].get("borrowed_ref") else {
                return false;
            };
            if br.get("type").and_then(|t| t.get("generic")).and_then(Json::as_str) != Some("Self")
            {
                return false;
            }
            let is_mut_self = br.get("is_mutable").and_then(Json::as_bool).unwrap_or(false);

            let mut params = Vec::new();
            let mut c_params = Vec::new();
            for (idx, entry) in inputs[1..].iter().enumerate() {
                let Some(pair) = entry.as_array() else {
                    return false;
                };
                if pair.len() != 2 || json_mentions_self(&pair[1]) {
                    return false;
                }
                let Ok((mt, pass)) = self.map_param_type(key.crate_idx, &pair[1], None) else {
                    return false;
                };
                let ok_param = matches!(
                    (&mt, pass),
                    (MappedType::Unit, _)
                        | (MappedType::Scalar { .. }, PassMode::ByValue | PassMode::Ref)
                        | (MappedType::Str, _)
                        | (MappedType::Slice { mutable: false, .. }, _)
                        | (MappedType::ValueStruct { .. }, PassMode::ByValue | PassMode::Ref)
                        | (MappedType::Enum { .. }, PassMode::ByValue | PassMode::Ref)
                );
                if !ok_param {
                    return false;
                }
                let spec = ParamSpec {
                    name: sanitize_param_ident(pair[0].as_str().unwrap_or("arg"), idx),
                    ty: mt,
                    pass,
                };
                let Ok(lowered) = self.lower_sync_param(&spec) else {
                    return false;
                };
                if !lowered.postlude.is_empty() {
                    return false;
                }
                if let MappedType::Slice { elem, mutable: false } = &spec.ty {
                    let Some(rust) = is_supported_scalar_vec_elem(elem) else {
                        return false;
                    };
                    if !is_direct_borrow_numeric(rust) {
                        return false;
                    }
                }
                if let MappedType::Enum { key: Some(ek), .. } = &spec.ty {
                    if !self.enum_layouts.get(ek).is_some_and(|e| e.is_unit_only) {
                        return false;
                    }
                }
                c_params.extend(lowered.c_params);
                params.push(spec);
            }

            let ret = match sig.get("output") {
                None | Some(Json::Null) => MappedType::Unit,
                Some(out_ty) => {
                    if json_mentions_self(out_ty) {
                        return false;
                    }
                    let Ok(mt) = self.map_type(key.crate_idx, out_ty, None, true) else {
                        return false;
                    };
                    mt
                }
            };
            if !self.is_flat_value_ret(&ret) {
                return false;
            }
            let mut ret_out_params = Vec::new();
            let mut ret_null_checks = Vec::new();
            let mut ret_writes = Vec::new();
            let mut enc = EncodeOut {
                params: &mut ret_out_params,
                null_checks: &mut ret_null_checks,
                writes: &mut ret_writes,
                prefix: "out_val",
                slot: 0,
            };
            if self
                .emit_encode_value_checked(&ret, "__val", &mut enc, 0)
                .is_err()
            {
                return false;
            }
            methods.push(BridgeMethod {
                name: mname.to_owned(),
                is_mut_self,
                params,
                c_params,
                ret,
                ret_out_params,
                ret_null_checks,
                ret_writes,
            });
        }

        let prefix = sanitize_ident(&self.crate_name);
        let new_sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(export_name), "bridge_new"));
        let drop_sym = self.alloc_c_sym(sym_with_mod(&prefix, mod_path, Some(export_name), "bridge_drop"));
        let bridge_struct = format!("SlimeBridge_{}", sanitize_ident(&new_sym));

        let mut struct_fields = vec!["    user_data: *mut core::ffi::c_void,".to_owned()];
        let mut new_params = vec![CAbiParam {
            name: "user_data".to_owned(),
            slime_ty: "MutPtr<u8>".to_owned(),
            rust_ty: "*mut core::ffi::c_void".to_owned(),
            pointer_kind: Some(PointerKind::MutPtr),
        }];
        let mut new_checks = Vec::new();
        let mut struct_inits = vec!["user_data".to_owned()];
        let mut trait_methods_rs = Vec::new();
        let mut invoke_fns = Vec::new();

        for (mi, m) in methods.iter().enumerate() {
            let mut cb_types = vec!["*mut core::ffi::c_void".to_owned()];
            for cp in &m.c_params {
                cb_types.push(cp.rust_ty.clone());
            }
            for rp in &m.ret_out_params {
                cb_types.push(rp.rust_ty.clone());
            }
            let cb_sig = format!("extern \"C\" fn({}) -> i32", cb_types.join(", "));
            let fn_field = format!("fn_{mi}");
            struct_fields.push(format!("    {fn_field}: {cb_sig},"));
            new_params.push(CAbiParam {
                name: fn_field.clone(),
                slime_ty: "Ptr<u8>".to_owned(),
                rust_ty: format!("Option<{cb_sig}>"),
                pointer_kind: Some(PointerKind::ConstPtr),
            });
            new_checks.push(format!(
                "let Some({fn_field}) = {fn_field} else {{ unsafe {{ out_status.write(SLIME_ABI_ERR_NULL_PTR); }} return core::ptr::null_mut(); }};"
            ));
            struct_inits.push(fn_field.clone());

            // Build impl <Trait> for SlimeBridge_<sym> method body.
            let mut rust_args_decl = vec![if m.is_mut_self {
                "&mut self".to_owned()
            } else {
                "&self".to_owned()
            }];
            let mut call_c_args = vec!["self.user_data".to_owned()];
            let mut flatten_stmts = Vec::new();
            for p in &m.params {
                let Some(rty) = self.rust_param_type_expr(&p.ty, p.pass) else {
                    return false;
                };
                rust_args_decl.push(format!("{}: {rty}", p.name));
                match &p.ty {
                    MappedType::Unit => {}
                    MappedType::Scalar { rust, .. } => {
                        let base = if p.pass == PassMode::Ref {
                            format!("*{}", p.name)
                        } else {
                            p.name.clone()
                        };
                        let c_ty = scalar_c_param_type(rust);
                        let enc_expr = match rust.as_str() {
                            "bool" => format!("u32::from({base})"),
                            "char" => format!("{base} as u32"),
                            "u8" | "u16" | "i8" | "i16" => format!("{base} as {c_ty}"),
                            _ => base,
                        };
                        call_c_args.push(enc_expr);
                    }
                    MappedType::Str => {
                        call_c_args.push(format!("{}.as_ptr()", p.name));
                        call_c_args.push(format!("{}.len()", p.name));
                    }
                    MappedType::Slice { mutable: false, .. } => {
                        call_c_args.push(format!("{}.as_ptr()", p.name));
                        call_c_args.push(format!("{}.len()", p.name));
                    }
                    MappedType::ValueStruct { .. } | MappedType::Enum { .. } => {
                        let mut flat = Vec::new();
                        if self
                            .flatten_value_fields(&p.ty, &p.name, "", 0, &mut flat)
                            .is_err()
                        {
                            return false;
                        }
                        for (fi, f) in flat.iter().enumerate() {
                            let fv = format!("__arg_{}_{fi}", p.name);
                            if f.is_unit_enum {
                                if !matches!(p.ty, MappedType::Enum { .. }) {
                                    return false;
                                }
                                let Some(arms) = self.unit_enum_match_arms(&f.rust_access, &p.ty) else {
                                    return false;
                                };
                                flatten_stmts.push(format!("let {fv}: i32 = {arms};"));
                            } else {
                                let c_ty = scalar_c_param_type(&f.scalar_rust);
                                let enc_expr = match f.scalar_rust.as_str() {
                                    "bool" => format!("u32::from({})", f.rust_access),
                                    "char" => format!("{} as u32", f.rust_access),
                                    "u8" | "u16" | "i8" | "i16" => {
                                        format!("{} as {c_ty}", f.rust_access)
                                    }
                                    _ => f.rust_access.clone(),
                                };
                                flatten_stmts.push(format!("let {fv}: {c_ty} = {enc_expr};"));
                            }
                            call_c_args.push(fv);
                        }
                    }
                    _ => return false,
                }
            }
            let mut out_inits = Vec::new();
            let mut dec_vars = Vec::new();
            for (ri, rp) in m.ret_out_params.iter().enumerate() {
                let inner_ty = rp.rust_ty.strip_prefix("*mut ").unwrap_or("i32");
                let ov = format!("__out_{ri}");
                out_inits.push(format!("let mut {ov} = core::mem::MaybeUninit::<{inner_ty}>::uninit();"));
                call_c_args.push(format!("{ov}.as_mut_ptr()"));
                dec_vars.push((ov.clone(), format!("unsafe {{ {ov}.assume_init() }}")));
            }
            let mut ret_pre = String::new();
            let mut slot = 0usize;
            let Some(ret_rust_ty) = self.rust_param_type_expr(&m.ret, PassMode::ByValue) else {
                return false;
            };
            let ret_expr = if matches!(m.ret, MappedType::Unit) {
                "()".to_owned()
            } else {
                let Ok(e) = self.construct_value_from_vars_with_err(
                    &m.ret,
                    &dec_vars,
                    0,
                    &mut slot,
                    &mut ret_pre,
                ) else {
                    return false;
                };
                e
            };
            trait_methods_rs.push(format!(
                "    fn {}({}) -> {ret_rust_ty} {{\n\
                 \x20       {}\n\
                 \x20       {}\n\
                 \x20       let __st = (self.{fn_field})({});\n\
                 \x20       assert_eq!(__st, SLIME_ABI_OK, \"trait bridge callback failed\");\n\
                 \x20       {ret_pre}\n\
                 \x20       {ret_expr}\n\
                 \x20   }}",
                rust_ident(&m.name),
                rust_args_decl.join(", "),
                flatten_stmts.join("\n        "),
                out_inits.join("\n        "),
                call_c_args.join(", "),
            ));

            // Build `slime_<crate>_<trait>_invoke_<method>` calling through `&dyn Trait` / `&mut dyn Trait`.
            let inv_sym = self.alloc_c_sym(sym_with_mod(
                &prefix,
                mod_path,
                Some(export_name),
                &format!("invoke_{}", m.name),
            ));
            let mut inv_params = vec![CAbiParam {
                name: "obj".to_owned(),
                slime_ty: "MutPtr<u8>".to_owned(),
                rust_ty: "*mut core::ffi::c_void".to_owned(),
                pointer_kind: Some(PointerKind::MutPtr),
            }];
            let mut preludes = Vec::new();
            let mut inv_call_args = Vec::new();
            for p in &m.params {
                let Ok(lowered) = self.lower_sync_param(p) else {
                    return false;
                };
                inv_params.extend(lowered.c_params);
                if !lowered.prelude.is_empty() {
                    preludes.push(lowered.prelude);
                }
                inv_call_args.push(lowered.expr);
            }
            inv_params.extend(m.ret_out_params.clone());
            let mut nc = vec!["obj.is_null()".to_owned()];
            nc.extend(m.ret_null_checks.clone());
            let recv = if m.is_mut_self {
                format!("unsafe {{ &mut **(obj as *mut Box<dyn {trait_rust_path}>) }}")
            } else {
                format!("unsafe {{ &**(obj as *const Box<dyn {trait_rust_path}>) }}")
            };
            let inv_call = format!(
                "{trait_rust_path}::{}({recv}{}{})",
                rust_ident(&m.name),
                if inv_call_args.is_empty() { "" } else { ", " },
                inv_call_args.join(", ")
            );
            let pre_s = if preludes.is_empty() {
                String::new()
            } else {
                format!("    {}\n", preludes.join("\n    "))
            };
            let inv_body = if matches!(m.ret, MappedType::Unit) {
                "Ok(()) => SLIME_ABI_OK,".to_owned()
            } else {
                format!(
                    "Ok(__val) => {{\n            {}\n            SLIME_ABI_OK\n        }}",
                    m.ret_writes.join("\n            ")
                )
            };
            let inv_rs = format!(
                "#[no_mangle] pub extern \"C\" fn {inv_sym}({}) -> i32 {{\n\
                 \x20   if {} {{ return SLIME_ABI_ERR_NULL_PTR; }}\n\
                 \x20   if (obj as usize) % core::mem::align_of::<Box<dyn {trait_rust_path}>>() != 0 {{ return SLIME_ABI_ERR_INVALID_ALIGN; }}\n\
                 {pre_s}\
                 \x20   match catch_unwind(AssertUnwindSafe(|| {inv_call})) {{\n\
                 \x20       {inv_body}\n\
                 \x20       Err(_) => SLIME_ABI_ERR_PANIC,\n\
                 \x20   }}\n\
                 }}",
                join_rust_params(&inv_params),
                nc.join(" || "),
            );
            let inv_slime_params = inv_params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.slime_ty))
                .collect::<Vec<_>>()
                .join(", ");
            invoke_fns.push((inv_sym, inv_params, inv_slime_params, inv_rs));
        }

        new_params.push(CAbiParam {
            name: "drop_fn".to_owned(),
            slime_ty: "Ptr<u8>".to_owned(),
            rust_ty: "Option<extern \"C\" fn(*mut core::ffi::c_void)>".to_owned(),
            pointer_kind: Some(PointerKind::ConstPtr),
        });
        new_params.push(CAbiParam {
            name: "out_status".to_owned(),
            slime_ty: "MutPtr<i32>".to_owned(),
            rust_ty: "*mut i32".to_owned(),
            pointer_kind: Some(PointerKind::MutPtr),
        });
        struct_fields.push("    drop_fn: Option<extern \"C\" fn(*mut core::ffi::c_void)>,".to_owned());
        struct_inits.push("drop_fn".to_owned());

        let new_rust_sig = join_rust_params(&new_params);
        let new_slime_params = new_params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.slime_ty))
            .collect::<Vec<_>>()
            .join(", ");
        let bridge_rs = format!(
            "struct {bridge_struct} {{\n{}\n}}\n\
             impl Drop for {bridge_struct} {{\n\
             \x20   fn drop(&mut self) {{\n\
             \x20       if let Some(d) = self.drop_fn {{ let _ = catch_unwind(AssertUnwindSafe(|| d(self.user_data))); }}\n\
             \x20   }}\n\
             }}\n\
             impl {trait_rust_path} for {bridge_struct} {{\n{}\n}}\n\
             #[no_mangle] pub extern \"C\" fn {new_sym}({new_rust_sig}) -> *mut core::ffi::c_void {{\n\
             \x20   if out_status.is_null() {{ return core::ptr::null_mut(); }}\n\
             \x20   {}\n\
             \x20   let __obj: Box<dyn {trait_rust_path}> = Box::new({bridge_struct} {{ {} }});\n\
             \x20   unsafe {{ out_status.write(SLIME_ABI_OK); }}\n\
             \x20   Box::into_raw(Box::new(__obj)) as *mut core::ffi::c_void\n\
             }}\n\
             #[no_mangle] pub extern \"C\" fn {drop_sym}(ptr: *mut core::ffi::c_void) {{\n\
             \x20   if !ptr.is_null() && (ptr as usize) % core::mem::align_of::<Box<dyn {trait_rust_path}>>() == 0 {{\n\
             \x20       let _ = catch_unwind(AssertUnwindSafe(|| unsafe {{ drop(Box::from_raw(ptr as *mut Box<dyn {trait_rust_path}>)); }}));\n\
             \x20   }}\n\
             }}",
            struct_fields.join("\n"),
            trait_methods_rs.join("\n"),
            new_checks.join("\n    "),
            struct_inits.join(", "),
        );

        let mut slime_block = format!(
            "// Trait-object vtable bridge for `{export_name}` (`Box<dyn {trait_rust_path}>`)\n\
             extern \"c\" fn {new_sym}({new_slime_params}) -> MutPtr<u8>\n\
             extern \"c\" fn {drop_sym}(ptr: MutPtr<u8>)\n"
        );
        self.emitted_shims.push(bridge_rs);
        let new_audit = AuditParam {
            name: "ptr".to_owned(),
            ty: "MutPtr<u8>".to_owned(),
            pointer_kind: Some(PointerKind::MutPtr),
        };
        let new_raw_cnt = new_params.iter().filter(|p| p.pointer_kind.is_some()).count() + 1;
        self.audit_symbols.push(AuditSymbol {
            name: new_sym,
            params: new_params
                .iter()
                .map(|p| AuditParam {
                    name: p.name.clone(),
                    ty: p.slime_ty.clone(),
                    pointer_kind: p.pointer_kind,
                })
                .collect(),
            ret_ty: "MutPtr<u8>".to_owned(),
            ret_pointer_kind: Some(PointerKind::MutPtr),
            raw_ptr_count: new_raw_cnt,
            has_mut_ptr: true,
            has_callback: true,
            capability: Some("RustFfi".to_owned()),
            fidelity: AuditFidelity::BoundaryTainted,
            reason: "constructs Box<dyn Trait> vtable bridge from C callbacks".to_owned(),
        });
        self.audit_symbols.push(AuditSymbol {
            name: drop_sym,
            params: vec![new_audit],
            ret_ty: "()".to_owned(),
            ret_pointer_kind: None,
            raw_ptr_count: 1,
            has_mut_ptr: true,
            has_callback: true,
            capability: Some("RustFfi".to_owned()),
            fidelity: AuditFidelity::BoundaryTainted,
            reason: "drops Box<dyn Trait> vtable bridge".to_owned(),
        });
        for (inv_sym, inv_params, inv_slime_params, inv_rs) in invoke_fns {
            let _ = writeln!(slime_block, "extern \"c\" fn {inv_sym}({inv_slime_params}) -> i32");
            self.emitted_shims.push(inv_rs);
            let raw_ptr_count = inv_params.iter().filter(|p| p.pointer_kind.is_some()).count();
            self.audit_symbols.push(AuditSymbol {
                name: inv_sym,
                params: inv_params
                    .iter()
                    .map(|p| AuditParam {
                        name: p.name.clone(),
                        ty: p.slime_ty.clone(),
                        pointer_kind: p.pointer_kind,
                    })
                    .collect(),
                ret_ty: "i32".to_owned(),
                ret_pointer_kind: None,
                raw_ptr_count,
                has_mut_ptr: true,
                has_callback: true,
                capability: Some("RustFfi".to_owned()),
                fidelity: AuditFidelity::BoundaryTainted,
                reason: "dispatches dynamic trait object method through vtable".to_owned(),
            });
        }
        self.emitted_trait_defs.push(slime_block);
        self.report.wrapped_traits += 1;
        true
    }

    fn rust_param_type_expr(&self, ty: &MappedType, pass: PassMode) -> Option<String> {
        let base = match ty {
            MappedType::Unit => "()".to_owned(),
            MappedType::Scalar { rust, .. } => rust.clone(),
            MappedType::Str => "&str".to_owned(),
            MappedType::Slice { elem, mutable: false } => {
                format!("&[{}]", is_supported_scalar_vec_elem(elem)?)
            }
            MappedType::ValueStruct { key, slime } | MappedType::Enum { key, slime } => {
                self.rust_type_path(key, slime).ok()?
            }
            _ => return None,
        };
        if matches!(ty, MappedType::Str | MappedType::Slice { .. }) {
            return Some(base);
        }
        Some(match pass {
            PassMode::ByValue => base,
            PassMode::Ref => format!("&{base}"),
            PassMode::MutRef => format!("&mut {base}"),
        })
    }

    fn unit_enum_match_arms(&self, access: &str, ty: &MappedType) -> Option<String> {
        let MappedType::Enum { key: Some(k), slime } = ty else {
            return None;
        };
        let el = self.enum_layouts.get(k)?;
        let rpath = self.rust_type_path(&Some(k.clone()), slime).ok()?;
        let arms = el
            .variants
            .iter()
            .enumerate()
            .map(|(vi, v)| format!("{rpath}::{} => {vi}i32", v.rust_name))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("match {access} {{ {arms}, _ => panic!(\"invalid enum variant\") }}"))
    }

    fn construct_value_from_vars_with_err(
        &self,
        ty: &MappedType,
        vars: &[(String, String)],
        depth: usize,
        slot: &mut usize,
        pre: &mut String,
    ) -> Result<String, (&'static str, String)> {
        if depth > 8 {
            return Err((R_BIND_EXTERN_TYPE, "value nesting depth exceeded".to_owned()));
        }
        match ty {
            MappedType::Unit => Ok("()".to_owned()),
            MappedType::Scalar { rust, .. } => {
                let (name, dec) = vars.get(*slot).ok_or((R_BIND_EXTERN_TYPE, "slot underflow".to_owned()))?;
                *slot += 1;
                let vname = format!("{name}_rv");
                let conv = match rust.as_str() {
                    "bool" => format!("{dec} != 0"),
                    "char" => format!("char::from_u32({dec}).expect(\"invalid char from trait callback\")"),
                    _ => dec.clone(),
                };
                let _ = writeln!(pre, "let {vname} = {conv};");
                Ok(vname)
            }
            MappedType::Enum { key, slime } => {
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing enum `{slime}`")))?;
                let el = self.enum_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("enum `{slime}` unavailable")))?;
                let rpath = self.rust_type_path(key, slime)?;
                let (name, dec) = vars.get(*slot).ok_or((R_BIND_EXTERN_TYPE, "slot underflow".to_owned()))?;
                *slot += 1;
                let arms = el
                    .variants
                    .iter()
                    .enumerate()
                    .map(|(vi, v)| format!("{vi}i32 => {rpath}::{}", v.rust_name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let vname = format!("{name}_ev");
                let _ = writeln!(pre, "let {vname} = match {dec} {{ {arms}, _ => panic!(\"invalid enum tag from trait callback\") }};");
                Ok(vname)
            }
            MappedType::Array { elem, len } => {
                let mut items = Vec::with_capacity(*len);
                for _ in 0..*len {
                    items.push(self.construct_value_from_vars_with_err(elem, vars, depth + 1, slot, pre)?);
                }
                Ok(format!("[{}]", items.join(", ")))
            }
            MappedType::ValueStruct { key, slime } => {
                let rpath = self.rust_type_path(key, slime)?;
                let k = key.as_ref().ok_or((R_BIND_EXTERN_TYPE, format!("missing struct `{slime}`")))?;
                let layout = self.struct_layouts.get(k).ok_or((R_BIND_EXTERN_TYPE, format!("struct `{slime}` unavailable")))?;
                match layout {
                    StructLayout::Unit => Ok(rpath),
                    StructLayout::Plain(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            let e = self.construct_value_from_vars_with_err(&f.ty, vars, depth + 1, slot, pre)?;
                            inits.push(format!("{}: {e}", f.rust_name));
                        }
                        Ok(format!("{rpath} {{ {} }}", inits.join(", ")))
                    }
                    StructLayout::Tuple(fields) => {
                        let mut inits = Vec::with_capacity(fields.len());
                        for f in fields {
                            inits.push(self.construct_value_from_vars_with_err(&f.ty, vars, depth + 1, slot, pre)?);
                        }
                        Ok(format!("{rpath}({})", inits.join(", ")))
                    }
                }
            }
            _ => Err((R_BIND_EXTERN_TYPE, "trait return type not flat-reconstructible".to_owned())),
        }
    }

    pub(super) fn record_audit_symbol(
        &mut self,
        sym: String,
        built: &BuiltShim,
        is_future: bool,
        reason: &str,
    ) {
        let audit_params: Vec<AuditParam> = built
            .c_params
            .iter()
            .map(|p| AuditParam {
                name: p.name.clone(),
                ty: p.slime_ty.clone(),
                pointer_kind: p.pointer_kind,
            })
            .collect();
        let raw_ptr_count = audit_params
            .iter()
            .filter(|p| p.pointer_kind.is_some())
            .count()
            + usize::from(built.ret_pointer_kind.is_some());
        let has_mut_ptr = audit_params
            .iter()
            .any(|p| p.pointer_kind == Some(PointerKind::MutPtr))
            || built.ret_pointer_kind == Some(PointerKind::MutPtr);
        let fidelity = if has_mut_ptr || is_future {
            AuditFidelity::BoundaryTainted
        } else {
            AuditFidelity::ValueLogged
        };
        self.audit_symbols.push(AuditSymbol {
            name: sym,
            params: audit_params,
            ret_ty: built.slime_ret.to_owned(),
            ret_pointer_kind: built.ret_pointer_kind,
            raw_ptr_count,
            has_mut_ptr,
            has_callback: is_future,
            capability: Some("RustFfi".to_owned()),
            fidelity,
            reason: reason.to_owned(),
        });
    }
}
