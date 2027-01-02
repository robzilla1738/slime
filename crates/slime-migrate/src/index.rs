//! Lightweight same-file / same-crate declaration index for type inference,
//! struct-update expansion, and root-module cycle breaking.

use crate::keywords::escape_ident;
use crate::types::translate_type;
use std::collections::{BTreeMap, BTreeSet};
use syn::{Fields, File, ImplItem, Item, ReturnType};

/// Collected type signatures and struct layouts across a single file or whole crate.
#[derive(Clone, Debug, Default)]
pub struct CrateIndex {
    pub(crate) glob_modules: BTreeMap<String, crate::glob_modules::Surface>,
    /// Module dot-path -> exported item names (`"*"` marks unresolved external glob re-export).
    pub(crate) mod_exported_names: BTreeMap<String, BTreeSet<String>>,
    /// Module dot-path -> exported item name -> `true` if proven non-trait, `false` if trait/unknown.
    pub(crate) mod_export_is_non_trait: BTreeMap<(String, String), bool>,
    /// Module dot-path -> ALL declared item names (incl. private, for descendant `super::` imports) -> `true` if non-trait.
    pub(crate) mod_all_item_is_non_trait: BTreeMap<(String, String), bool>,
    /// Trait name -> method names declared in that trait (used for sound `SequenceDispatch`).
    pub(crate) trait_method_names: BTreeMap<String, BTreeSet<String>>,
    /// Unambiguous `#[derive(Clone)]` type names (no lifetimes/generics/raw ptr/`Box`).
    pub(crate) derive_clone_types: BTreeMap<String, Option<bool>>,
    /// Type names with a manual `impl Clone` (disables pure-derive `.cloned()` elision).
    pub(crate) custom_clone_types: BTreeSet<String>,
    /// Unambiguous `#[derive(Debug)]` type definitions with no manual `impl Debug`.
    pub(crate) debug_types: BTreeMap<String, Option<DebugTypeDef>>,
    /// Type names that have a manual `impl Debug` (disables auto `#[derive(Debug)]` helpers).
    pub(crate) custom_debug_types: BTreeSet<String>,
    /// Checked direct Display adapters by unambiguous nominal type.
    pub(crate) display_types: BTreeMap<String, Option<bool>>,
    /// Mutable parameter positions, including any explicit receiver. An
    /// empty owner indexes bare calls. Conflicting signatures resolve to None.
    pub(crate) call_modes: BTreeMap<(String, String), Option<Vec<bool>>>,
    /// Parameter positions expecting `mut f: FnMut(...)` (for call-site `mut ` insertion).
    pub(crate) fn_mut_params: BTreeMap<(String, String), Option<Vec<bool>>>,
    /// Free function name -> simplified Slime return type (only when unambiguous).
    pub fn_rets: BTreeMap<String, Option<String>>,
    /// Free function name -> unambiguous safe Rust `&`/`&mut` return depth.
    pub fn_ret_ref_depths: BTreeMap<String, Option<usize>>,
    /// `(TypeName, method_name)` -> simplified Slime return type (only when unambiguous).
    pub method_rets: BTreeMap<(String, String), Option<String>>,
    /// `(TypeName, method_name)` -> unambiguous safe Rust `&`/`&mut` return depth.
    pub method_ret_ref_depths: BTreeMap<(String, String), Option<usize>>,
    /// `const` / `static` name -> simplified Slime type (only when unambiguous).
    pub const_types: BTreeMap<String, Option<String>>,
    /// `const` / `static` name -> unambiguous safe Rust `&`/`&mut` depth.
    pub const_ref_depths: BTreeMap<String, Option<usize>>,
    /// `(TypeName, CONST_NAME)` -> simplified Slime type (only when unambiguous).
    pub assoc_const_types: BTreeMap<(String, String), Option<String>>,
    /// `(TypeName, CONST_NAME)` -> unambiguous safe Rust `&`/`&mut` depth.
    pub assoc_const_ref_depths: BTreeMap<(String, String), Option<usize>>,
    /// `(StructName, field_name)` -> unambiguous safe Rust `&`/`&mut` depth.
    pub field_ref_depths: BTreeMap<(String, String), Option<usize>>,
    /// Tuple struct name -> unambiguous ordered field Slime types.
    pub tuple_struct_fields: BTreeMap<String, Option<Vec<String>>>,
    /// Tuple struct name -> unambiguous ordered field safe-ref depths.
    pub tuple_struct_ref_depths: BTreeMap<String, Option<Vec<usize>>>,
    /// Enum name -> unambiguous ordered variant names (for `use EnumName::*;` expansion).
    pub(crate) enum_variant_lists: BTreeMap<String, Option<Vec<String>>>,
    /// `(EnumName, VariantName)` -> unambiguous integer discriminant for C-like unit enums.
    pub(crate) unit_enum_discs: BTreeMap<(String, String), Option<i128>>,
    /// `(EnumName, VariantName)` -> unambiguous tuple-variant payload Slime types.
    pub enum_variant_fields: BTreeMap<(String, String), Option<Vec<String>>>,
    /// `(EnumName, VariantName)` -> unambiguous tuple-variant payload safe-ref depths.
    pub enum_variant_ref_depths: BTreeMap<(String, String), Option<Vec<usize>>>,
    /// `(EnumName, VariantName)` -> unambiguous struct-variant `(field -> Slime type)`.
    pub enum_struct_fields: BTreeMap<(String, String), Option<BTreeMap<String, String>>>,
    /// `(EnumName, VariantName)` -> unambiguous struct-variant `(field -> safe-ref depth)`.
    pub enum_struct_ref_depths: BTreeMap<(String, String), Option<BTreeMap<String, usize>>>,
    /// `(ModuleLeafName, fn_name)` -> unambiguous free function return type.
    pub mod_fn_rets: BTreeMap<(String, String), Option<String>>,
    /// `(ModuleLeafName, fn_name)` -> unambiguous free function return safe-ref depth.
    pub mod_fn_ret_ref_depths: BTreeMap<(String, String), Option<usize>>,
    /// Type alias name -> unambiguous Slime target type.
    pub type_aliases: BTreeMap<String, Option<String>>,
    /// Struct name -> ordered named fields `(escaped_name, slime_ty)`.
    pub struct_fields: BTreeMap<String, Vec<(String, String)>>,
    /// Named structs that exist unambiguously in this crate.
    ambiguous_structs: BTreeSet<String>,
    /// Set of struct/enum type names declared with lifetime params or borrowed fields.
    pub view_types: BTreeSet<String>,
    /// Type name -> unambiguously `#[derive(Copy)]` with no lifetimes, borrows, raw pointers, or `Box`.
    pub copy_types: BTreeMap<String, Option<bool>>,
    /// Type name -> unambiguous field/variant Slime types for transitive fail-closed Copy checks.
    pub copy_field_tys: BTreeMap<String, Option<Vec<String>>>,
}

impl CrateIndex {
    fn index_call_modes(
        &mut self,
        owner: &str,
        sig: &syn::Signature,
        shadowed_fn_traits: &BTreeSet<String>,
    ) {
        let modes = sig.inputs.iter().map(|arg| match arg {
            syn::FnArg::Receiver(r) => r.reference.is_some() && r.mutability.is_some(),
            syn::FnArg::Typed(p) => matches!(&*p.ty, syn::Type::Reference(r) if r.mutability.is_some()),
        }).collect();
        let fn_mut_modes: Vec<bool> = sig.inputs.iter().map(|arg| match arg {
            syn::FnArg::Receiver(_) => false,
            syn::FnArg::Typed(p) => is_impl_fn_mut_ty(&p.ty, shadowed_fn_traits),
        }).collect();
        let key = (owner.to_owned(), escape_ident(&sig.ident.to_string()));
        insert_unambiguous_val(&mut self.call_modes, key.clone(), modes);
        insert_unambiguous_val(&mut self.fn_mut_params, key, fn_mut_modes);
    }

    /// Builds an index from a single parsed Rust file.
    pub fn from_file(file: &File) -> Self {
        let mut idx = Self::default();
        idx.collect_file(file);
        idx
    }

    /// Indexes all top-level and inline-module declarations in `file`.
    pub fn collect_file(&mut self, file: &File) {
        self.collect_items(&file.items, None);
    }

    /// Indexes declarations in `file`, also recording module-qualified free function signatures.
    pub fn collect_file_with_mod(&mut self, file: &File, mod_leaf: Option<&str>) {
        self.collect_items(&file.items, mod_leaf);
    }

    fn collect_items(&mut self, items: &[Item], mod_leaf: Option<&str>) {
        use crate::emit_item::display;
        let paths = display::paths(items);
        let shadowed_fn_traits = crate::emit_item::collect_shadowed_fn_traits(items, "", None);
        for item in items {
            match item {
                Item::Mod(im) => {
                    if let Some((_, sub)) = &im.content {
                        let sub_leaf = escape_ident(&im.ident.to_string());
                        self.collect_items(sub, Some(&sub_leaf));
                    }
                }
                Item::Fn(func) => {
                    let name = escape_ident(&func.sig.ident.to_string());
                    let ret = return_type_name(&func.sig.output, None);
                    let depth = return_safe_ref_depth(&func.sig.output);
                    self.index_call_modes("", &func.sig, &shadowed_fn_traits);
                    if let Some(owner) = mod_leaf {
                        self.index_call_modes(owner, &func.sig, &shadowed_fn_traits);
                    }
                    insert_unambiguous(&mut self.fn_rets, name.clone(), ret.clone());
                    insert_unambiguous_val(&mut self.fn_ret_ref_depths, name.clone(), depth);
                    if let Some(m) = mod_leaf {
                        insert_unambiguous(
                            &mut self.mod_fn_rets,
                            (m.to_owned(), name.clone()),
                            ret,
                        );
                        insert_unambiguous_val(
                            &mut self.mod_fn_ret_ref_depths,
                            (m.to_owned(), name),
                            depth,
                        );
                    }
                }
                Item::Const(ic) => {
                    let name = escape_ident(&ic.ident.to_string());
                    if name != "_" {
                        let ty = translate_type(&ic.ty, None).text;
                        insert_unambiguous(&mut self.const_types, name.clone(), ty);
                        insert_unambiguous_val(
                            &mut self.const_ref_depths,
                            name,
                            crate::emit_expr::safe_ref_depth_of_type(&ic.ty),
                        );
                    }
                }
                Item::Static(ist) => {
                    let name = escape_ident(&ist.ident.to_string());
                    let ty = translate_type(&ist.ty, None).text;
                    insert_unambiguous(&mut self.const_types, name.clone(), ty);
                    insert_unambiguous_val(
                        &mut self.const_ref_depths,
                        name,
                        crate::emit_expr::safe_ref_depth_of_type(&ist.ty),
                    );
                }
                Item::Type(it) => {
                    let tname = escape_ident(&it.ident.to_string());
                    let target = translate_type(&it.ty, None).text;
                    if target != tname {
                        insert_unambiguous(&mut self.type_aliases, tname, target);
                    }
                }
                Item::Trait(tr) => {
                    let tname = escape_ident(&tr.ident.to_string());
                    for ti in &tr.items {
                        if let syn::TraitItem::Fn(tf) = ti {
                            let mname = escape_ident(&tf.sig.ident.to_string());
                            self.trait_method_names
                                .entry(tname.clone())
                                .or_default()
                                .insert(mname.clone());
                            let ret = return_type_name(&tf.sig.output, Some(&tname));
                            self.index_call_modes(&tname, &tf.sig, &shadowed_fn_traits);
                            let key = (tname.clone(), mname);
                            insert_unambiguous(&mut self.method_rets, key.clone(), ret);
                            insert_unambiguous_val(
                                &mut self.method_ret_ref_depths,
                                key,
                                return_safe_ref_depth(&tf.sig.output),
                            );
                        }
                    }
                }
                Item::Struct(is) => {
                    let sname = escape_ident(&is.ident.to_string());
                    let is_view = crate::lifetimes::has_lifetime_params(&is.generics)
                        || is.fields.iter().any(|f| crate::lifetimes::is_borrowed_type(&f.ty));
                    if is_view {
                        self.view_types.insert(sname.clone());
                    }
                    let field_tys: Vec<String> = is
                        .fields
                        .iter()
                        .map(|f| translate_type(&f.ty, Some(&sname)).text)
                        .collect();
                    let safe_copy = has_derive_copy(&is.attrs)
                        && !is_view
                        && is.generics.params.is_empty()
                        && is.fields.iter().all(|f| !type_has_ptr_or_box(&f.ty));
                    let safe_derive_clone = has_derive_named(&is.attrs, "Clone")
                        && !is_view
                        && is.generics.params.is_empty()
                        && is.fields.iter().all(|f| !type_has_ptr_or_box(&f.ty));
                    insert_unambiguous_val(&mut self.derive_clone_types, sname.clone(), safe_derive_clone);
                    if has_derive_named(&is.attrs, "Debug")
                        && !is_view
                        && is.generics.params.is_empty()
                        && is.fields.iter().all(|f| !type_has_ptr_or_box(&f.ty))
                    {
                        let def = match &is.fields {
                            Fields::Unit => DebugTypeDef::UnitStruct,
                            Fields::Unnamed(u) => DebugTypeDef::TupleStruct(
                                u.unnamed.iter().map(|f| translate_type(&f.ty, Some(&sname)).text).collect(),
                            ),
                            Fields::Named(n) => DebugTypeDef::NamedStruct(
                                n.named.iter().filter_map(|f| {
                                    Some((escape_ident(&f.ident.as_ref()?.to_string()), translate_type(&f.ty, Some(&sname)).text))
                                }).collect(),
                            ),
                        };
                        insert_unambiguous_val(&mut self.debug_types, sname.clone(), def);
                    }
                    insert_unambiguous_val(&mut self.copy_types, sname.clone(), safe_copy);
                    insert_unambiguous_val(&mut self.copy_field_tys, sname.clone(), field_tys);
                    match &is.fields {
                        Fields::Named(named) => {
                            let fields: Vec<(String, String)> = named
                                .named
                                .iter()
                                .filter_map(|f| {
                                    let fname = escape_ident(&f.ident.as_ref()?.to_string());
                                    let fty = translate_type(&f.ty, Some(&sname)).text;
                                    insert_unambiguous_val(
                                        &mut self.field_ref_depths,
                                        (sname.clone(), fname.clone()),
                                        crate::emit_expr::safe_ref_depth_of_type(&f.ty),
                                    );
                                    Some((fname, fty))
                                })
                                .collect();
                            if self.ambiguous_structs.contains(&sname) {
                                continue;
                            }
                            if let Some(prev) = self.struct_fields.get(&sname) {
                                if *prev != fields {
                                    self.struct_fields.remove(&sname);
                                    self.ambiguous_structs.insert(sname);
                                }
                            } else {
                                self.struct_fields.insert(sname, fields);
                            }
                        }
                        Fields::Unnamed(unnamed) => {
                            let tys: Vec<String> = unnamed
                                .unnamed
                                .iter()
                                .map(|f| translate_type(&f.ty, Some(&sname)).text)
                                .collect();
                            let depths: Vec<usize> = unnamed
                                .unnamed
                                .iter()
                                .map(|f| crate::emit_expr::safe_ref_depth_of_type(&f.ty))
                                .collect();
                            insert_unambiguous_val(
                                &mut self.tuple_struct_fields,
                                sname.clone(),
                                tys,
                            );
                            insert_unambiguous_val(
                                &mut self.tuple_struct_ref_depths,
                                sname,
                                depths,
                            );
                        }
                        Fields::Unit => {}
                    }
                }
                Item::Enum(ie) => {
                    let ename = escape_ident(&ie.ident.to_string());
                    let all_variants: Vec<String> = ie
                        .variants
                        .iter()
                        .map(|v| escape_ident(&v.ident.to_string()))
                        .collect();
                    insert_unambiguous_val(&mut self.enum_variant_lists, ename.clone(), all_variants);
                    let is_view = crate::lifetimes::has_lifetime_params(&ie.generics)
                        || ie
                            .variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .any(|f| crate::lifetimes::is_borrowed_type(&f.ty));
                    let field_tys: Vec<String> = ie
                        .variants
                        .iter()
                        .flat_map(|v| v.fields.iter())
                        .map(|f| translate_type(&f.ty, Some(&ename)).text)
                        .collect();
                    let safe_copy = has_derive_copy(&ie.attrs)
                        && !is_view
                        && ie.generics.params.is_empty()
                        && ie
                            .variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .all(|f| !type_has_ptr_or_box(&f.ty));
                    let safe_derive_clone = has_derive_named(&ie.attrs, "Clone")
                        && !is_view
                        && ie.generics.params.is_empty()
                        && ie
                            .variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .all(|f| !type_has_ptr_or_box(&f.ty));
                    insert_unambiguous_val(&mut self.derive_clone_types, ename.clone(), safe_derive_clone);
                    if has_derive_named(&ie.attrs, "Debug")
                        && !is_view
                        && ie.generics.params.is_empty()
                        && ie
                            .variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .all(|f| !type_has_ptr_or_box(&f.ty))
                    {
                        let variants = ie
                            .variants
                            .iter()
                            .map(|v| {
                                let vname = escape_ident(&v.ident.to_string());
                                let kind = match &v.fields {
                                    Fields::Unit => DebugVariantKind::Unit,
                                    Fields::Unnamed(u) => DebugVariantKind::Tuple(
                                        u.unnamed.iter().map(|f| translate_type(&f.ty, Some(&ename)).text).collect(),
                                    ),
                                    Fields::Named(n) => DebugVariantKind::Struct(
                                        n.named.iter().filter_map(|f| {
                                            Some((escape_ident(&f.ident.as_ref()?.to_string()), translate_type(&f.ty, Some(&ename)).text))
                                        }).collect(),
                                    ),
                                };
                                (vname, kind)
                            })
                            .collect();
                        insert_unambiguous_val(&mut self.debug_types, ename.clone(), DebugTypeDef::Enum(variants));
                    }
                    insert_unambiguous_val(&mut self.copy_types, ename.clone(), safe_copy);
                    insert_unambiguous_val(&mut self.copy_field_tys, ename.clone(), field_tys);
                    if !ie.variants.is_empty()
                        && ie.variants.iter().all(|v| matches!(v.fields, Fields::Unit))
                    {
                        let mut next_disc: Option<i128> = Some(0);
                        for v in &ie.variants {
                            let disc = if let Some((_, expr)) = &v.discriminant {
                                eval_int_discriminant(expr)
                            } else {
                                next_disc
                            };
                            if let Some(d) = disc {
                                insert_unambiguous_val(
                                    &mut self.unit_enum_discs,
                                    (ename.clone(), escape_ident(&v.ident.to_string())),
                                    d,
                                );
                                next_disc = d.checked_add(1);
                            } else {
                                next_disc = None;
                            }
                        }
                    }
                    for v in &ie.variants {
                        let vname = escape_ident(&v.ident.to_string());
                        match &v.fields {
                            Fields::Unnamed(u) => {
                                let tys: Vec<String> = u
                                    .unnamed
                                    .iter()
                                    .map(|f| translate_type(&f.ty, Some(&ename)).text)
                                    .collect();
                                let depths: Vec<usize> = u
                                    .unnamed
                                    .iter()
                                    .map(|f| crate::emit_expr::safe_ref_depth_of_type(&f.ty))
                                    .collect();
                                insert_unambiguous_val(
                                    &mut self.enum_variant_fields,
                                    (ename.clone(), vname.clone()),
                                    tys,
                                );
                                insert_unambiguous_val(
                                    &mut self.enum_variant_ref_depths,
                                    (ename.clone(), vname),
                                    depths,
                                );
                            }
                            Fields::Named(n) => {
                                let mut flds = BTreeMap::new();
                                let mut depths = BTreeMap::new();
                                for f in &n.named {
                                    if let Some(id) = &f.ident {
                                        let fnm = escape_ident(&id.to_string());
                                        flds.insert(
                                            fnm.clone(),
                                            translate_type(&f.ty, Some(&ename)).text,
                                        );
                                        depths.insert(
                                            fnm,
                                            crate::emit_expr::safe_ref_depth_of_type(&f.ty),
                                        );
                                    }
                                }
                                insert_unambiguous_val(
                                    &mut self.enum_struct_fields,
                                    (ename.clone(), vname.clone()),
                                    flds,
                                );
                                insert_unambiguous_val(
                                    &mut self.enum_struct_ref_depths,
                                    (ename.clone(), vname),
                                    depths,
                                );
                            }
                            Fields::Unit => {}
                        }
                    }
                }
                Item::Impl(imp) => {
                    let raw_target = translate_type(&imp.self_ty, None).text;
                    let target = crate::types::strip_generic_args(&raw_target).to_owned();
                    if display::is_display(imp, &paths) {
                        let supported = matches!(imp.items.as_slice(), [ImplItem::Fn(m)] if display::adapter(m).is_some());
                        insert_unambiguous_val(&mut self.display_types, target.clone(), supported);
                    }
                    if let Some((_, tp, _)) = &imp.trait_ {
                        if tp.segments.last().is_some_and(|s| s.ident == "Debug") {
                            self.custom_debug_types.insert(target.clone());
                        }
                        if tp.segments.last().is_some_and(|s| s.ident == "Clone") {
                            self.custom_clone_types.insert(target.clone());
                        }
                    }
                    for ii in &imp.items {
                        match ii {
                            ImplItem::Fn(mf) => {
                                let mname = escape_ident(&mf.sig.ident.to_string());
                                let ret = return_type_name(&mf.sig.output, Some(&target));
                                self.index_call_modes(&target, &mf.sig, &shadowed_fn_traits);
                                let key = (target.clone(), mname);
                                insert_unambiguous(&mut self.method_rets, key.clone(), ret);
                                insert_unambiguous_val(
                                    &mut self.method_ret_ref_depths,
                                    key,
                                    return_safe_ref_depth(&mf.sig.output),
                                );
                            }
                            ImplItem::Const(mc) => {
                                let cname = escape_ident(&mc.ident.to_string());
                                let cty = translate_type(&mc.ty, Some(&target)).text;
                                let key = (target.clone(), cname);
                                insert_unambiguous(&mut self.assoc_const_types, key.clone(), cty);
                                insert_unambiguous_val(
                                    &mut self.assoc_const_ref_depths,
                                    key,
                                    crate::emit_expr::safe_ref_depth_of_type(&mc.ty),
                                );
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Looks up a free function's unambiguous return type.
    pub fn fn_ret(&self, name: &str) -> Option<&str> {
        self.fn_rets.get(name)?.as_deref()
    }

    /// Looks up a free function's unambiguous safe-ref return depth (`0` when ambiguous/unknown).
    pub fn fn_ret_ref_depth(&self, name: &str) -> usize {
        self.fn_ret_ref_depths.get(name).and_then(|v| *v).unwrap_or(0)
    }

    /// Looks up an impl method or associated function's unambiguous return type.
    pub fn method_ret(&self, ty: &str, method: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(ty);
        self.method_rets
            .get(&(bare.to_owned(), method.to_owned()))?
            .as_deref()
    }

    /// Looks up a method/assoc-fn's unambiguous safe-ref return depth (`0` when ambiguous/unknown).
    pub fn method_ret_ref_depth(&self, ty: &str, method: &str) -> usize {
        let bare = crate::types::strip_generic_args(ty);
        self.method_ret_ref_depths
            .get(&(bare.to_owned(), method.to_owned()))
            .and_then(|v| *v)
            .unwrap_or(0)
    }

    /// Looks up a `const`/`static` item's unambiguous type.
    pub fn const_type(&self, name: &str) -> Option<&str> {
        self.const_types.get(name)?.as_deref()
    }

    /// Looks up a `const`/`static` item's unambiguous safe-ref depth (`0` when ambiguous/unknown).
    pub fn const_ref_depth(&self, name: &str) -> usize {
        self.const_ref_depths.get(name).and_then(|v| *v).unwrap_or(0)
    }

    /// Looks up a `Type::CONST` associated constant's unambiguous type.
    pub fn assoc_const_type(&self, ty: &str, name: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(ty);
        self.assoc_const_types
            .get(&(bare.to_owned(), name.to_owned()))?
            .as_deref()
    }

    /// Looks up a `Type::CONST` associated constant's unambiguous safe-ref depth.
    pub fn assoc_const_ref_depth(&self, ty: &str, name: &str) -> usize {
        let bare = crate::types::strip_generic_args(ty);
        self.assoc_const_ref_depths
            .get(&(bare.to_owned(), name.to_owned()))
            .and_then(|v| *v)
            .unwrap_or(0)
    }

    /// Avoid interpreting a locally declared Default trait or type as the prelude trait.
    pub(crate) fn is_std_default<'a>(&self, segments: impl Iterator<Item = &'a syn::PathSegment>) -> bool {
        let path = segments.map(|s| s.ident.to_string()).collect::<Vec<_>>().join("::");
        match path.as_str() {
            "Default" => !self.method_rets.contains_key(&("Default".to_owned(), "default".to_owned())),
            "std::default::Default" | "core::default::Default" => true,
            _ => false,
        }
    }

    /// Returns the unambiguous integer discriminant for a unit-enum variant.
    pub(crate) fn unit_enum_discriminant(&self, ename: &str, vname: &str) -> Option<i128> {
        self.unit_enum_discs
            .get(&(ename.to_owned(), vname.to_owned()))?
            .to_owned()
    }

    /// Looks up a named struct field's Slime type.
    pub fn field_type(&self, struct_ty: &str, field: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(struct_ty);
        self.struct_fields
            .get(bare)?
            .iter()
            .find(|(f, _)| f == field)
            .map(|(_, t)| t.as_str())
    }

    /// Looks up a named struct field's unambiguous safe-ref depth (`0` when ambiguous/unknown).
    pub fn field_ref_depth(&self, struct_ty: &str, field: &str) -> usize {
        let bare = crate::types::strip_generic_args(struct_ty);
        self.field_ref_depths
            .get(&(bare.to_owned(), field.to_owned()))
            .and_then(|v| *v)
            .unwrap_or(0)
    }

    /// Looks up a tuple struct field's unambiguous Slime type by index.
    pub fn tuple_field_type(&self, struct_ty: &str, idx: usize) -> Option<&str> {
        let bare = crate::types::strip_generic_args(struct_ty);
        self.tuple_struct_fields
            .get(bare)?
            .as_ref()?
            .get(idx)
            .map(String::as_str)
    }

    /// Looks up a tuple struct field's unambiguous safe-ref depth by index.
    pub fn tuple_field_ref_depth(&self, struct_ty: &str, idx: usize) -> usize {
        let bare = crate::types::strip_generic_args(struct_ty);
        self.tuple_struct_ref_depths
            .get(bare)
            .and_then(|v| v.as_ref())
            .and_then(|v| v.get(idx).copied())
            .unwrap_or(0)
    }

    /// Looks up an unambiguous module-qualified free function's return type.
    pub fn mod_fn_ret(&self, mod_leaf: &str, name: &str) -> Option<&str> {
        self.mod_fn_rets
            .get(&(mod_leaf.to_owned(), name.to_owned()))?
            .as_deref()
    }

    /// Looks up an unambiguous module-qualified free function's safe-ref return depth.
    pub fn mod_fn_ret_ref_depth(&self, mod_leaf: &str, name: &str) -> usize {
        self.mod_fn_ret_ref_depths
            .get(&(mod_leaf.to_owned(), name.to_owned()))
            .and_then(|v| *v)
            .unwrap_or(0)
    }

    /// Follows unambiguous `type Alias = Target;` aliases up to 16 hops with cycle guard.
    pub fn resolve_type_alias<'a>(&'a self, ty: &'a str) -> &'a str {
        let mut cur = ty;
        for _ in 0..16 {
            let bare = crate::types::strip_generic_args(cur);
            if bare != cur {
                break;
            }
            let Some(Some(next)) = self.type_aliases.get(bare) else {
                break;
            };
            if next == cur || next == ty {
                break;
            }
            cur = next.as_str();
        }
        cur
    }

    /// Looks up an unambiguous tuple enum variant payload type by index.
    pub fn enum_variant_field(&self, enum_ty: &str, variant: &str, idx: usize) -> Option<&str> {
        let bare = crate::types::strip_generic_args(enum_ty);
        self.enum_variant_fields
            .get(&(bare.to_owned(), variant.to_owned()))?
            .as_ref()?
            .get(idx)
            .map(String::as_str)
    }

    /// Looks up an unambiguous tuple enum variant payload safe-ref depth by index.
    pub fn enum_variant_ref_depth(&self, enum_ty: &str, variant: &str, idx: usize) -> usize {
        let bare = crate::types::strip_generic_args(enum_ty);
        self.enum_variant_ref_depths
            .get(&(bare.to_owned(), variant.to_owned()))
            .and_then(|v| v.as_ref())
            .and_then(|v| v.get(idx).copied())
            .unwrap_or(0)
    }

    /// Looks up an unambiguous struct enum variant field's Slime type.
    pub fn enum_struct_field(&self, enum_ty: &str, variant: &str, field: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(enum_ty);
        self.enum_struct_fields
            .get(&(bare.to_owned(), variant.to_owned()))?
            .as_ref()?
            .get(field)
            .map(String::as_str)
    }

    /// Looks up an unambiguous struct enum variant field's safe-ref depth.
    pub fn enum_struct_ref_depth(&self, enum_ty: &str, variant: &str, field: &str) -> usize {
        let bare = crate::types::strip_generic_args(enum_ty);
        self.enum_struct_ref_depths
            .get(&(bare.to_owned(), variant.to_owned()))
            .and_then(|v| v.as_ref())
            .and_then(|m| m.get(field).copied())
            .unwrap_or(0)
    }

    /// Returns the ordered field names of an unambiguous named struct.
    pub fn struct_field_names(&self, struct_ty: &str) -> Option<Vec<&str>> {
        let bare = crate::types::strip_generic_args(struct_ty);
        Some(
            self.struct_fields
                .get(bare)?
                .iter()
                .map(|(f, _)| f.as_str())
                .collect(),
        )
    }

    /// Returns true only when `ty` is a primitive Copy scalar or an unambiguous non-generic,
    /// non-view `#[derive(Copy)]` struct/enum whose every field/variant type (after resolving
    /// `type` aliases) is transitively proven free of raw pointers, `Box`, `NonNull`, interior
    /// mutability wrappers, unknown/external types, and cycles. Fails closed on ambiguity.
    pub fn is_known_copy_type(&self, ty: &str) -> bool {
        let mut visiting = BTreeSet::new();
        self.is_safe_copy_type_rec(ty.trim(), &mut visiting, 0)
    }

    fn is_safe_copy_type_rec(&self, ty: &str, visiting: &mut BTreeSet<String>, depth: usize) -> bool {
        if depth > 16 || ty.is_empty() {
            return false;
        }
        let resolved = self.resolve_type_alias(ty).trim();
        if resolved.is_empty()
            || resolved == "unknown"
            || resolved.contains("Ptr<")
            || resolved.contains("MutPtr<")
            || resolved.contains("Box<")
            || resolved.contains("NonNull")
            || resolved.contains("UnsafeCell")
            || resolved.contains("Cell")
            || resolved.contains("MaybeUninit")
            || resolved.contains("ManuallyDrop")
            || resolved.contains("dyn ")
            || resolved.contains('*')
        {
            return false;
        }
        if matches!(
            resolved,
            "bool" | "char" | "f32" | "f64"
                | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
                | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
                | "()"
        ) {
            return true;
        }
        if let Some(inner) = resolved.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
            return self.is_safe_copy_type_rec(inner.trim(), visiting, depth + 1);
        }
        if let Some(inner) = resolved.strip_prefix("Result<").and_then(|s| s.strip_suffix('>')) {
            let parts = split_top_level_args(inner);
            return parts.len() == 2
                && self.is_safe_copy_type_rec(parts[0], visiting, depth + 1)
                && self.is_safe_copy_type_rec(parts[1], visiting, depth + 1);
        }
        if let Some(inner) = resolved.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            // Only fixed-size `[T; N]` arrays are Copy; slices `[T]` are not Copy.
            if let Some((elem, _len)) = inner.rsplit_once(';') {
                return self.is_safe_copy_type_rec(elem.trim(), visiting, depth + 1);
            }
            return false;
        }
        if let Some(inner) = resolved.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let parts = split_top_level_args(inner);
            return !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| self.is_safe_copy_type_rec(part, visiting, depth + 1));
        }
        if resolved.contains('<') || resolved.contains('.') || self.view_types.contains(resolved) {
            return false;
        }
        if self.copy_types.get(resolved).copied() != Some(Some(true)) {
            return false;
        }
        let Some(Some(fields)) = self.copy_field_tys.get(resolved) else {
            return false;
        };
        if !visiting.insert(resolved.to_owned()) {
            return false;
        }
        let ok = fields
            .iter()
            .all(|f| self.is_safe_copy_type_rec(f, visiting, depth + 1));
        visiting.remove(resolved);
        ok
    }

    /// Returns true only when `ty` is an unambiguous non-generic, non-view `#[derive(Clone)]`
    /// type (with no manual `impl Clone`) or a container/tuple of pure-clone values (excluding bare
    /// `String`, so `xs: &[String]` keeps its explicit `.cloned()` review contract).
    pub(crate) fn is_pure_derive_clone_lookup(&self, ty: &str) -> bool {
        let resolved = self.resolve_type_alias(ty).trim();
        if matches!(resolved, "String" | "str" | "unknown" | "") {
            return false;
        }
        let mut visiting = BTreeSet::new();
        self.is_pure_clone_rec(resolved, &mut visiting, 0, true)
    }

    fn is_pure_clone_rec(
        &self,
        ty: &str,
        visiting: &mut BTreeSet<String>,
        depth: usize,
        is_root: bool,
    ) -> bool {
        if depth > 12 || ty.is_empty() {
            return false;
        }
        let resolved = self.resolve_type_alias(ty).trim();
        if resolved.is_empty()
            || resolved == "unknown"
            || resolved.contains("Ptr<")
            || resolved.contains("MutPtr<")
            || resolved.contains("Box<")
            || resolved.contains("NonNull")
            || resolved.contains("UnsafeCell")
            || resolved.contains("RefCell")
            || resolved.contains("Cell")
            || resolved.contains("MaybeUninit")
            || resolved.contains("ManuallyDrop")
            || resolved.contains("Arc<")
            || resolved.contains("Rc<")
            || resolved.contains("Mutex<")
            || resolved.contains("RwLock<")
            || resolved.contains("dyn ")
            || resolved.contains('*')
        {
            return false;
        }
        if matches!(
            resolved,
            "bool" | "char" | "f32" | "f64"
                | "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
                | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
                | "()"
        ) {
            return true;
        }
        if !is_root && matches!(resolved, "String" | "str") {
            return true;
        }
        if let Some(inner) = resolved
            .strip_prefix("Option<")
            .or_else(|| resolved.strip_prefix("Vec<"))
            .or_else(|| resolved.strip_prefix("Set<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            return self.is_pure_clone_rec(inner.trim(), visiting, depth + 1, false);
        }
        if let Some(inner) = resolved
            .strip_prefix("Result<")
            .or_else(|| resolved.strip_prefix("Map<"))
            .and_then(|s| s.strip_suffix('>'))
        {
            let parts = split_top_level_args(inner);
            return parts.len() == 2
                && self.is_pure_clone_rec(parts[0], visiting, depth + 1, false)
                && self.is_pure_clone_rec(parts[1], visiting, depth + 1, false);
        }
        if let Some(inner) = resolved.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some((elem, _len)) = inner.rsplit_once(';') {
                return self.is_pure_clone_rec(elem.trim(), visiting, depth + 1, false);
            }
            return false;
        }
        if let Some(inner) = resolved.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            let parts = split_top_level_args(inner);
            return !parts.is_empty()
                && parts
                    .iter()
                    .all(|p| self.is_pure_clone_rec(p, visiting, depth + 1, false));
        }
        if resolved.contains('<')
            || resolved.contains('.')
            || self.view_types.contains(resolved)
            || self.custom_clone_types.contains(resolved)
        {
            return false;
        }
        if self.derive_clone_types.get(resolved).copied() != Some(Some(true)) {
            return false;
        }
        let Some(Some(fields)) = self.copy_field_tys.get(resolved) else {
            return false;
        };
        if !visiting.insert(resolved.to_owned()) {
            return false;
        }
        let ok = fields
            .iter()
            .all(|f| self.is_pure_clone_rec(f, visiting, depth + 1, false));
        visiting.remove(resolved);
        ok
    }

    /// Returns true if a glob import (`foo.*`) in `module_dot` could shadow any name in `forbidden`.
    /// Fails closed whenever the target module is unknown or transitively re-exports an unresolved glob.
    pub(crate) fn glob_import_may_shadow(
        &self,
        glob_path: &str,
        module_dot: &str,
        forbidden: &[&str],
    ) -> bool {
        let Some(base) = glob_path.strip_suffix(".*") else {
            return true;
        };
        let target = if let Some(rest) = base.strip_prefix("crate.") {
            rest.to_owned()
        } else if base == "crate" {
            String::new()
        } else if base == "super" || base.starts_with("super.") {
            let mut segs: Vec<&str> = if module_dot.is_empty() {
                Vec::new()
            } else {
                module_dot.split('.').collect()
            };
            let mut rem = base;
            loop {
                if segs.pop().is_none() {
                    return true;
                }
                if rem == "super" {
                    rem = "";
                    break;
                }
                if let Some(next) = rem.strip_prefix("super.") {
                    rem = next;
                    if !rem.starts_with("super.") && rem != "super" {
                        break;
                    }
                } else {
                    break;
                }
            }
            if rem.is_empty() {
                segs.join(".")
            } else if segs.is_empty() {
                rem.to_owned()
            } else {
                format!("{}.{rem}", segs.join("."))
            }
        } else if module_dot.is_empty() {
            base.to_owned()
        } else {
            format!("{module_dot}.{base}")
        };
        let mut visiting = BTreeSet::new();
        self.mod_export_may_shadow(&target, forbidden, &mut visiting, 0)
    }

    fn mod_export_may_shadow(
        &self,
        target: &str,
        forbidden: &[&str],
        visiting: &mut BTreeSet<String>,
        depth: usize,
    ) -> bool {
        if depth > 8 {
            return true;
        }
        let Some(names) = self.mod_exported_names.get(target) else {
            return true;
        };
        if !visiting.insert(target.to_owned()) {
            return false;
        }
        for name in names {
            if name == "*" {
                visiting.remove(target);
                return true;
            }
            if let Some(reexp_mod) = name.strip_prefix("glob:") {
                if self.mod_export_may_shadow(reexp_mod, forbidden, visiting, depth + 1) {
                    visiting.remove(target);
                    return true;
                }
            } else if forbidden.contains(&name.as_str()) {
                visiting.remove(target);
                return true;
            }
        }
        visiting.remove(target);
        false
    }

    /// Resolves a crate-local dotted import path (e.g. `crate.types.LocalId`) and checks
    /// whether it is proven non-trait (`Some(true)`), a trait with optional known method names,
    /// or unknown/external (`None`).
    pub(crate) fn classify_crate_import(
        &self,
        raw_path: &str,
        module_dot: &str,
    ) -> CrateImportClass {
        if self.mod_exported_names.is_empty() {
            return CrateImportClass::Unknown;
        }
        let resolved = if let Some(rest) = raw_path.strip_prefix("crate.") {
            rest.to_owned()
        } else if let Some(mut rem) = raw_path.strip_prefix("super.") {
            let mut segs: Vec<&str> = if module_dot.is_empty() {
                Vec::new()
            } else {
                module_dot.split('.').collect()
            };
            if segs.pop().is_none() {
                return CrateImportClass::Unknown;
            }
            while let Some(next) = rem.strip_prefix("super.") {
                if segs.pop().is_none() {
                    return CrateImportClass::Unknown;
                }
                rem = next;
            }
            if segs.is_empty() {
                rem.to_owned()
            } else {
                format!("{}.{rem}", segs.join("."))
            }
        } else if let Some(rest) = raw_path.strip_prefix("self.") {
            if module_dot.is_empty() {
                rest.to_owned()
            } else {
                format!("{module_dot}.{rest}")
            }
        } else if raw_path
            .split_once('.')
            .is_some_and(|(pkg, _)| self.mod_exported_names.contains_key(pkg))
        {
            raw_path.to_owned()
        } else {
            return CrateImportClass::Unknown;
        };
        if let Some(base) = resolved.strip_suffix(".*") {
            let mut visiting = BTreeSet::new();
            let mut methods = BTreeSet::new();
            if self.collect_glob_trait_methods(base, &mut visiting, &mut methods, 0) {
                return CrateImportClass::KnownTraits(methods);
            }
            return CrateImportClass::Unknown;
        }
        let (mod_part, item_name) = resolved
            .rsplit_once('.')
            .map_or(("", resolved.as_str()), |(m, i)| (m, i));
        let mut visiting = BTreeSet::new();
        if let Some(cls) = self.classify_mod_item(mod_part, item_name, &mut visiting, 0) {
            return cls;
        }
        // In Rust, descendants may import private items from ancestor modules via `super::`.
        if raw_path.starts_with("super.") && is_strict_descendant(module_dot, mod_part) {
            if let Some(&is_non_trait) = self
                .mod_all_item_is_non_trait
                .get(&(mod_part.to_owned(), item_name.to_owned()))
            {
                return if is_non_trait {
                    CrateImportClass::NonTrait
                } else {
                    match self.trait_method_names.get(item_name) {
                        Some(ms) => CrateImportClass::KnownTraits(ms.clone()),
                        None => CrateImportClass::Unknown,
                    }
                };
            }
        }
        CrateImportClass::Unknown
    }

    /// Returns `Some(NonTrait|KnownTraits)` if found, `Some(Unknown)` if any reachable module
    /// has an unresolved external glob or conflicting classification, or `None` if positively absent.
    fn classify_mod_item(
        &self,
        mod_part: &str,
        item_name: &str,
        visiting: &mut BTreeSet<String>,
        depth: usize,
    ) -> Option<CrateImportClass> {
        if depth > 8 {
            return Some(CrateImportClass::Unknown);
        }
        match self.mod_export_is_non_trait.get(&(mod_part.to_owned(), item_name.to_owned())) {
            Some(true) => return Some(CrateImportClass::NonTrait),
            Some(false) => {
                return Some(match self.trait_method_names.get(item_name) {
                    Some(ms) => CrateImportClass::KnownTraits(ms.clone()),
                    None => CrateImportClass::Unknown,
                });
            }
            None => {}
        }
        let full = if mod_part.is_empty() {
            item_name.to_owned()
        } else {
            format!("{mod_part}.{item_name}")
        };
        if self.mod_exported_names.contains_key(&full) {
            return Some(CrateImportClass::NonTrait);
        }
        let names = self.mod_exported_names.get(mod_part)?;
        if !visiting.insert(mod_part.to_owned()) {
            return None;
        }
        let mut matched: Option<CrateImportClass> = None;
        for name in names {
            if name == "*" {
                visiting.remove(mod_part);
                return Some(CrateImportClass::Unknown);
            }
            if let Some(reexp_mod) = name.strip_prefix("glob:") {
                match self.classify_mod_item(reexp_mod, item_name, visiting, depth + 1) {
                    Some(CrateImportClass::NonTrait) => {
                        if matches!(matched, Some(CrateImportClass::KnownTraits(_))) {
                            visiting.remove(mod_part);
                            return Some(CrateImportClass::Unknown);
                        }
                        matched = Some(CrateImportClass::NonTrait);
                    }
                    Some(CrateImportClass::KnownTraits(ms)) => match &mut matched {
                        Some(CrateImportClass::NonTrait) => {
                            visiting.remove(mod_part);
                            return Some(CrateImportClass::Unknown);
                        }
                        Some(CrateImportClass::KnownTraits(prev)) => prev.extend(ms),
                        None => matched = Some(CrateImportClass::KnownTraits(ms)),
                        Some(CrateImportClass::Unknown) => {}
                    },
                    Some(CrateImportClass::Unknown) => {
                        visiting.remove(mod_part);
                        return Some(CrateImportClass::Unknown);
                    }
                    None => {}
                }
            }
        }
        visiting.remove(mod_part);
        matched
    }

    fn collect_glob_trait_methods(
        &self,
        target: &str,
        visiting: &mut BTreeSet<String>,
        out: &mut BTreeSet<String>,
        depth: usize,
    ) -> bool {
        if depth > 8 {
            return false;
        }
        let Some(names) = self.mod_exported_names.get(target) else {
            return false;
        };
        if !visiting.insert(target.to_owned()) {
            return true;
        }
        for name in names {
            if name == "*" {
                visiting.remove(target);
                return false;
            }
            if matches!(name.as_str(), "Vec" | "HashMap" | "HashSet" | "BTreeMap" | "BTreeSet") {
                visiting.remove(target);
                return false;
            }
            if let Some(reexp_mod) = name.strip_prefix("glob:") {
                if !self.collect_glob_trait_methods(reexp_mod, visiting, out, depth + 1) {
                    visiting.remove(target);
                    return false;
                }
            } else if self
                .mod_export_is_non_trait
                .get(&(target.to_owned(), name.clone()))
                == Some(&false)
            {
                let Some(ms) = self.trait_method_names.get(name) else {
                    visiting.remove(target);
                    return false;
                };
                out.extend(ms.iter().cloned());
            }
        }
        visiting.remove(target);
        true
    }

    /// Overlays declarations from the current file on top of the crate-wide index so private
    /// same-name types/functions in different files (e.g. two `struct Cost` or `fn req_str`)
    /// resolve cleanly inside their declaring file instead of degrading to ambiguous `None`.
    pub(crate) fn overlay_local_file(&mut self, file: &File) {
        let mut local = Self::default();
        local.collect_file(file);
        // Never override a name that this file imports explicitly from another module.
        let mut imported_names = BTreeSet::new();
        for item in &file.items {
            if let Item::Use(iu) = item {
                let mut leaves = Vec::new();
                crate::collect_use_leaves(&iu.tree, Vec::new(), &mut leaves);
                for leaf in leaves {
                    let (_, name) = leaf.split_once(" as ").map_or_else(
                        || ("", leaf.rsplit('.').next().unwrap_or("")),
                        |(p, a)| (p, a.trim()),
                    );
                    if !matches!(name, "" | "*" | "_") {
                        imported_names.insert(name.to_owned());
                    }
                }
            }
        }
        overlay_opt_map(&mut self.fn_rets, &local.fn_rets, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.fn_ret_ref_depths, &local.fn_ret_ref_depths, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.const_types, &local.const_types, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.const_ref_depths, &local.const_ref_depths, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.type_aliases, &local.type_aliases, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.copy_types, &local.copy_types, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.copy_field_tys, &local.copy_field_tys, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.derive_clone_types, &local.derive_clone_types, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.debug_types, &local.debug_types, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.tuple_struct_fields, &local.tuple_struct_fields, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.tuple_struct_ref_depths, &local.tuple_struct_ref_depths, |k| !imported_names.contains(k));
        overlay_opt_map(&mut self.method_rets, &local.method_rets, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.method_ret_ref_depths, &local.method_ret_ref_depths, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.assoc_const_types, &local.assoc_const_types, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.assoc_const_ref_depths, &local.assoc_const_ref_depths, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.field_ref_depths, &local.field_ref_depths, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.enum_variant_fields, &local.enum_variant_fields, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.enum_variant_ref_depths, &local.enum_variant_ref_depths, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.enum_struct_fields, &local.enum_struct_fields, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.enum_struct_ref_depths, &local.enum_struct_ref_depths, |(t, _)| !imported_names.contains(t));
        overlay_opt_map(&mut self.unit_enum_discs, &local.unit_enum_discs, |(t, _)| !imported_names.contains(t));
        for (sname, fields) in local.struct_fields {
            if !imported_names.contains(&sname) {
                self.struct_fields.insert(sname.clone(), fields);
                self.ambiguous_structs.remove(&sname);
            }
        }
        self.custom_debug_types.extend(local.custom_debug_types);
        self.custom_clone_types.extend(local.custom_clone_types);
    }

    /// Conservatively merges declarations from a dependency `CrateIndex`.
    /// Any cross-crate collision with differing signatures degrades to `None` (ambiguous).
    pub fn merge_from(&mut self, other: &Self) {
        self.view_types.extend(other.view_types.iter().cloned());
        self.custom_debug_types.extend(other.custom_debug_types.iter().cloned());
        self.custom_clone_types.extend(other.custom_clone_types.iter().cloned());
        merge_opt_map(&mut self.derive_clone_types, &other.derive_clone_types);
        merge_opt_map(&mut self.debug_types, &other.debug_types);
        for (mod_key, names) in &other.mod_exported_names {
            self.mod_exported_names
                .entry(mod_key.clone())
                .or_default()
                .extend(names.iter().cloned());
        }
        for (k, v) in &other.mod_export_is_non_trait {
            self.mod_export_is_non_trait
                .entry(k.clone())
                .and_modify(|cur| *cur &= *v)
                .or_insert(*v);
        }
        for (tname, methods) in &other.trait_method_names {
            self.trait_method_names
                .entry(tname.clone())
                .or_default()
                .extend(methods.iter().cloned());
        }
        merge_opt_map(&mut self.call_modes, &other.call_modes);
        merge_opt_map(&mut self.fn_mut_params, &other.fn_mut_params);
        merge_opt_map(&mut self.fn_rets, &other.fn_rets);
        merge_opt_map(&mut self.fn_ret_ref_depths, &other.fn_ret_ref_depths);
        merge_opt_map(&mut self.method_rets, &other.method_rets);
        merge_opt_map(&mut self.method_ret_ref_depths, &other.method_ret_ref_depths);
        merge_opt_map(&mut self.const_types, &other.const_types);
        merge_opt_map(&mut self.const_ref_depths, &other.const_ref_depths);
        merge_opt_map(&mut self.assoc_const_types, &other.assoc_const_types);
        merge_opt_map(&mut self.assoc_const_ref_depths, &other.assoc_const_ref_depths);
        merge_opt_map(&mut self.field_ref_depths, &other.field_ref_depths);
        merge_opt_map(&mut self.tuple_struct_fields, &other.tuple_struct_fields);
        merge_opt_map(&mut self.tuple_struct_ref_depths, &other.tuple_struct_ref_depths);
        merge_opt_map(&mut self.enum_variant_fields, &other.enum_variant_fields);
        merge_opt_map(&mut self.unit_enum_discs, &other.unit_enum_discs);
        merge_opt_map(&mut self.enum_variant_lists, &other.enum_variant_lists);
        merge_opt_map(&mut self.enum_variant_ref_depths, &other.enum_variant_ref_depths);
        merge_opt_map(&mut self.enum_struct_fields, &other.enum_struct_fields);
        merge_opt_map(&mut self.enum_struct_ref_depths, &other.enum_struct_ref_depths);
        merge_opt_map(&mut self.mod_fn_rets, &other.mod_fn_rets);
        merge_opt_map(&mut self.mod_fn_ret_ref_depths, &other.mod_fn_ret_ref_depths);
        merge_opt_map(&mut self.type_aliases, &other.type_aliases);
        merge_opt_map(&mut self.copy_types, &other.copy_types);
        merge_opt_map(&mut self.copy_field_tys, &other.copy_field_tys);
        for s in &other.ambiguous_structs {
            self.struct_fields.remove(s);
            self.ambiguous_structs.insert(s.clone());
        }
        for (sname, fields) in &other.struct_fields {
            if self.ambiguous_structs.contains(sname) {
                continue;
            }
            if let Some(prev) = self.struct_fields.get(sname) {
                if prev != fields {
                    self.struct_fields.remove(sname);
                    self.ambiguous_structs.insert(sname.clone());
                }
            } else {
                self.struct_fields.insert(sname.clone(), fields.clone());
            }
        }
    }
}

fn is_strict_descendant(desc: &str, anc: &str) -> bool {
    if anc.is_empty() {
        return !desc.is_empty();
    }
    desc.len() > anc.len()
        && desc.starts_with(anc)
        && desc.as_bytes().get(anc.len()) == Some(&b'.')
}

fn overlay_opt_map<K: Ord + Clone, V: Clone>(
    dst: &mut BTreeMap<K, Option<V>>,
    src: &BTreeMap<K, Option<V>>,
    keep: impl Fn(&K) -> bool,
) {
    for (k, v) in src {
        if let Some(val) = v {
            if keep(k) {
                dst.insert(k.clone(), Some(val.clone()));
            }
        }
    }
}

fn eval_int_discriminant(expr: &syn::Expr) -> Option<i128> {
    match expr {
        syn::Expr::Paren(p) => eval_int_discriminant(&p.expr),
        syn::Expr::Group(g) => eval_int_discriminant(&g.expr),
        syn::Expr::Lit(el) => match &el.lit {
            syn::Lit::Int(li) => li.base10_parse::<i128>().ok(),
            _ => None,
        },
        syn::Expr::Unary(eu) if matches!(eu.op, syn::UnOp::Neg(_)) => {
            eval_int_discriminant(&eu.expr).and_then(i128::checked_neg)
        }
        _ => None,
    }
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let p = s[start..idx].trim();
                if !p.is_empty() {
                    parts.push(p);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn merge_opt_map<K: Ord + Clone, V: PartialEq + Clone>(
    dst: &mut BTreeMap<K, Option<V>>,
    src: &BTreeMap<K, Option<V>>,
) {
    for (k, v) in src {
        match v {
            None => {
                dst.insert(k.clone(), None);
            }
            Some(val) => match dst.get_mut(k) {
                None => {
                    dst.insert(k.clone(), Some(val.clone()));
                }
                Some(existing) => {
                    if existing.as_ref() != Some(val) {
                        *existing = None;
                    }
                }
            },
        }
    }
}

fn insert_unambiguous<K: Ord>(map: &mut BTreeMap<K, Option<String>>, key: K, val: String) {
    insert_unambiguous_val(map, key, val);
}

fn insert_unambiguous_val<K: Ord, V: PartialEq>(map: &mut BTreeMap<K, Option<V>>, key: K, val: V) {
    match map.get_mut(&key) {
        None => {
            map.insert(key, Some(val));
        }
        Some(existing) => {
            if existing.as_ref() != Some(&val) {
                *existing = None;
            }
        }
    }
}

fn return_type_name(output: &ReturnType, self_ty: Option<&str>) -> String {
    match output {
        ReturnType::Default => "()".to_owned(),
        ReturnType::Type(_, ty) => translate_type(ty, self_ty).text,
    }
}

/// Simplified layout of an unambiguous `#[derive(Debug)]` type for exact helper emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DebugTypeDef {
    UnitStruct,
    TupleStruct(Vec<String>),
    NamedStruct(Vec<(String, String)>),
    Enum(Vec<(String, DebugVariantKind)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DebugVariantKind {
    Unit,
    Tuple(Vec<String>),
    Struct(Vec<(String, String)>),
}

pub(crate) enum CrateImportClass {
    NonTrait,
    KnownTraits(BTreeSet<String>),
    Unknown,
}

fn has_derive_copy(attrs: &[syn::Attribute]) -> bool {
    has_derive_named(attrs, "Copy")
}

fn has_derive_named(attrs: &[syn::Attribute], target: &str) -> bool {
    let mut found = false;
    for attr in attrs {
        if attr.path().is_ident("derive") {
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident(target) {
                    found = true;
                }
                Ok(())
            });
        }
    }
    found
}

fn type_has_ptr_or_box(ty: &syn::Type) -> bool {
    let text = translate_type(ty, None).text;
    text.contains("Ptr<") || text.contains("MutPtr<") || text.contains("Box<")
}

fn return_safe_ref_depth(output: &ReturnType) -> usize {
    match output {
        ReturnType::Default => 0,
        ReturnType::Type(_, ty) => crate::emit_expr::safe_ref_depth_of_type(ty),
    }
}

fn is_impl_fn_mut_ty(ty: &syn::Type, shadowed_fn_traits: &BTreeSet<String>) -> bool {
    let mut inner = ty;
    loop {
        match inner {
            syn::Type::Paren(p) => inner = &p.elem,
            syn::Type::Group(g) => inner = &g.elem,
            _ => break,
        }
    }
    let syn::Type::Reference(tr) = inner else {
        return false;
    };
    if tr.mutability.is_none() {
        return false;
    }
    let mut target = tr.elem.as_ref();
    loop {
        match target {
            syn::Type::Paren(p) => target = &p.elem,
            syn::Type::Group(g) => target = &g.elem,
            _ => break,
        }
    }
    let syn::Type::ImplTrait(it) = target else {
        return false;
    };
    if it.bounds.len() != 1 {
        return false;
    }
    let Some(syn::TypeParamBound::Trait(tb)) = it.bounds.first() else {
        return false;
    };
    if tb.lifetimes.is_some() || !matches!(tb.modifier, syn::TraitBoundModifier::None) {
        return false;
    }
    let joined = tb
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if !matches!(
        joined.as_str(),
        "FnMut" | "std::ops::FnMut" | "core::ops::FnMut"
    ) {
        return false;
    }
    let is_bare = tb.path.segments.len() == 1;
    let root_seg = tb.path.segments.first().map(|s| s.ident.to_string());
    !((is_bare
        && (shadowed_fn_traits.contains("FnMut") || shadowed_fn_traits.contains("*")))
        || (!is_bare
            && root_seg
                .as_deref()
                .is_some_and(|r| shadowed_fn_traits.contains(r))))
}
