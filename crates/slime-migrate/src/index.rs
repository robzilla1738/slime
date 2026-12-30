//! Lightweight same-file / same-crate declaration index for type inference,
//! struct-update expansion, and root-module cycle breaking.

use crate::keywords::escape_ident;
use crate::types::translate_type;
use std::collections::{BTreeMap, BTreeSet};
use syn::{Fields, File, ImplItem, Item, ReturnType};

/// Collected type signatures and struct layouts across a single file or whole crate.
#[derive(Clone, Debug, Default)]
pub struct CrateIndex {
    /// Free function name -> simplified Slime return type (only when unambiguous).
    pub fn_rets: BTreeMap<String, Option<String>>,
    /// `(TypeName, method_name)` -> simplified Slime return type (only when unambiguous).
    pub method_rets: BTreeMap<(String, String), Option<String>>,
    /// `const` / `static` name -> simplified Slime type (only when unambiguous).
    pub const_types: BTreeMap<String, Option<String>>,
    /// `(TypeName, CONST_NAME)` -> simplified Slime type (only when unambiguous).
    pub assoc_const_types: BTreeMap<(String, String), Option<String>>,
    /// Struct name -> ordered named fields `(escaped_name, slime_ty)`.
    pub struct_fields: BTreeMap<String, Vec<(String, String)>>,
    /// Named structs that exist unambiguously in this crate.
    ambiguous_structs: BTreeSet<String>,
    /// Set of struct/enum type names declared with lifetime params or borrowed fields.
    pub view_types: BTreeSet<String>,
}

impl CrateIndex {
    /// Builds an index from a single parsed Rust file.
    pub fn from_file(file: &File) -> Self {
        let mut idx = Self::default();
        idx.collect_file(file);
        idx
    }

    /// Indexes all top-level and inline-module declarations in `file`.
    pub fn collect_file(&mut self, file: &File) {
        self.collect_items(&file.items);
    }

    fn collect_items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Mod(im) => {
                    if let Some((_, sub)) = &im.content {
                        self.collect_items(sub);
                    }
                }
                Item::Fn(func) => {
                    let name = escape_ident(&func.sig.ident.to_string());
                    let ret = return_type_name(&func.sig.output, None);
                    insert_unambiguous(&mut self.fn_rets, name, ret);
                }
                Item::Const(ic) => {
                    let name = escape_ident(&ic.ident.to_string());
                    if name != "_" {
                        let ty = translate_type(&ic.ty, None).text;
                        insert_unambiguous(&mut self.const_types, name, ty);
                    }
                }
                Item::Static(ist) => {
                    let name = escape_ident(&ist.ident.to_string());
                    let ty = translate_type(&ist.ty, None).text;
                    insert_unambiguous(&mut self.const_types, name, ty);
                }
                Item::Struct(is) => {
                    let sname = escape_ident(&is.ident.to_string());
                    if crate::lifetimes::has_lifetime_params(&is.generics)
                        || is.fields.iter().any(|f| crate::lifetimes::is_borrowed_type(&f.ty))
                    {
                        self.view_types.insert(sname.clone());
                    }
                    if let Fields::Named(named) = &is.fields {
                        let fields: Vec<(String, String)> = named
                            .named
                            .iter()
                            .filter_map(|f| {
                                let fname = escape_ident(&f.ident.as_ref()?.to_string());
                                let fty = translate_type(&f.ty, Some(&sname)).text;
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
                }
                Item::Impl(imp) => {
                    let raw_target = translate_type(&imp.self_ty, None).text;
                    let target = crate::types::strip_generic_args(&raw_target).to_owned();
                    for ii in &imp.items {
                        match ii {
                            ImplItem::Fn(mf) => {
                                let mname = escape_ident(&mf.sig.ident.to_string());
                                let ret = return_type_name(&mf.sig.output, Some(&target));
                                insert_unambiguous(
                                    &mut self.method_rets,
                                    (target.clone(), mname),
                                    ret,
                                );
                            }
                            ImplItem::Const(mc) => {
                                let cname = escape_ident(&mc.ident.to_string());
                                let cty = translate_type(&mc.ty, Some(&target)).text;
                                insert_unambiguous(
                                    &mut self.assoc_const_types,
                                    (target.clone(), cname),
                                    cty,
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

    /// Looks up an impl method or associated function's unambiguous return type.
    pub fn method_ret(&self, ty: &str, method: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(ty);
        self.method_rets
            .get(&(bare.to_owned(), method.to_owned()))?
            .as_deref()
    }

    /// Looks up a `const`/`static` item's unambiguous type.
    pub fn const_type(&self, name: &str) -> Option<&str> {
        self.const_types.get(name)?.as_deref()
    }

    /// Looks up a `Type::CONST` associated constant's unambiguous type.
    pub fn assoc_const_type(&self, ty: &str, name: &str) -> Option<&str> {
        let bare = crate::types::strip_generic_args(ty);
        self.assoc_const_types
            .get(&(bare.to_owned(), name.to_owned()))?
            .as_deref()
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
}

fn insert_unambiguous<K: Ord>(map: &mut BTreeMap<K, Option<String>>, key: K, val: String) {
    match map.get_mut(&key) {
        None => {
            map.insert(key, Some(val));
        }
        Some(existing) => {
            if existing.as_deref() != Some(val.as_str()) {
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
