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
    /// Checked direct Display adapters by unambiguous nominal type.
    pub(crate) display_types: BTreeMap<String, Option<bool>>,
    /// Mutable parameter positions, including any explicit receiver. An
    /// empty owner indexes bare calls. Conflicting signatures resolve to None.
    pub(crate) call_modes: BTreeMap<(String, String), Option<Vec<bool>>>,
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
    fn index_call_modes(&mut self, owner: &str, sig: &syn::Signature) {
        let modes = sig.inputs.iter().map(|arg| match arg {
            syn::FnArg::Receiver(r) => r.reference.is_some() && r.mutability.is_some(),
            syn::FnArg::Typed(p) => matches!(&*p.ty, syn::Type::Reference(r) if r.mutability.is_some()),
        }).collect();
        let key = (owner.to_owned(), escape_ident(&sig.ident.to_string()));
        insert_unambiguous_val(&mut self.call_modes, key, modes);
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
                    self.index_call_modes("", &func.sig);
                    if let Some(owner) = mod_leaf {
                        self.index_call_modes(owner, &func.sig);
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
                            let ret = return_type_name(&tf.sig.output, Some(&tname));
                            self.index_call_modes(&tname, &tf.sig);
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
                    insert_unambiguous_val(&mut self.copy_types, ename.clone(), safe_copy);
                    insert_unambiguous_val(&mut self.copy_field_tys, ename.clone(), field_tys);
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
                    for ii in &imp.items {
                        match ii {
                            ImplItem::Fn(mf) => {
                                let mname = escape_ident(&mf.sig.ident.to_string());
                                let ret = return_type_name(&mf.sig.output, Some(&target));
                                self.index_call_modes(&target, &mf.sig);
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
        if let Some(inner) = resolved.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            // Only fixed-size `[T; N]` arrays are Copy; slices `[T]` are not Copy.
            if let Some((elem, _len)) = inner.rsplit_once(';') {
                return self.is_safe_copy_type_rec(elem.trim(), visiting, depth + 1);
            }
            return false;
        }
        if let Some(inner) = resolved.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            if inner.contains('(') || inner.contains('<') || inner.contains('[') {
                return false;
            }
            return inner
                .split(',')
                .all(|part| self.is_safe_copy_type_rec(part.trim(), visiting, depth + 1));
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

    /// Conservatively merges declarations from a dependency `CrateIndex`.
    /// Any cross-crate collision with differing signatures degrades to `None` (ambiguous).
    pub fn merge_from(&mut self, other: &Self) {
        merge_opt_map(&mut self.call_modes, &other.call_modes);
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

fn has_derive_copy(attrs: &[syn::Attribute]) -> bool {
    let mut found = false;
    for attr in attrs {
        if attr.path().is_ident("derive") {
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("Copy") {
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
