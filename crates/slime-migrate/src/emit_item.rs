//! Rust item emitter: modules, uses, structs, enums, traits, impls, functions, tests, and derives.

pub(crate) mod display;
mod from_str;
pub(crate) mod hasher;
pub(crate) mod owned_iter;
pub(crate) mod into_text;
pub(crate) mod once_static;

use crate::emit::Emitter;
use crate::keywords::{escape_ident, escape_path_seg};
use crate::lifetimes::{analyze_fn_borrows, has_lifetime_params, is_borrowed_type, is_known_copy_type};
use crate::safety::{
    obligation_for_static_mut, obligation_for_unsafe_fn, obligation_for_unsafe_impl,
    obligation_for_unsafe_trait, obligations_for_foreign_mod,
};
use crate::types::{
    format_trait_bounds, translate_generic_params, translate_type, translate_where_clause,
};
use quote::ToTokens;
use std::collections::BTreeSet;
use syn::{
    Attribute, Fields, FnArg, ImplItem, Item, ItemEnum, ItemFn, ItemImpl, ItemMod, ItemStruct,
    ItemTrait, ItemUse, Pat, ReturnType, Signature, TraitItem, UseTree, Visibility,
};

fn trait_path(imp: &ItemImpl) -> Option<String> {
    let (None, path, _) = imp.trait_.as_ref()? else { return None };
    Some(path.segments.iter().map(|s| s.ident.to_string()).collect::<Vec<_>>().join("."))
}

fn standard_trait_paths(items: &[Item], module: &str, name: &str) -> BTreeSet<String> {
    let mut local = crate::collect_file_local_names(items);
    let mut imports = Vec::new();
    for item in items {
        if let Item::Use(import) = item {
            let mut lines = Vec::new();
            crate::collect_use_leaves(&import.tree, Vec::new(), &mut lines);
            for line in lines {
                let (path, alias) = line.split_once(" as ").unwrap_or_else(|| {
                    (line.as_str(), line.rsplit('.').next().unwrap_or_default())
                });
                if matches!(alias, "std" | "core") && path != alias {
                    local.insert(alias.to_owned());
                }
                if import.attrs.is_empty() {
                    imports.push((path.to_owned(), alias.to_owned()));
                }
            }
        }
    }
    let mut paths = BTreeSet::new();
    for root in ["std", "core"] {
        if local.contains(root) { continue; }
        let prefix = format!("{root}.{module}");
        let full = format!("{prefix}.{name}");
        for (path, alias) in &imports {
            if *path == prefix || path.strip_suffix(".self") == Some(prefix.as_str()) {
                paths.insert(format!("{alias}.{name}"));
            } else if *path == full {
                paths.insert(alias.clone());
            }
        }
        paths.insert(full);
    }
    paths
}

pub(crate) fn collect_shadowed_fn_traits(
    items: &[Item],
    module_dot: &str,
    index: Option<&crate::index::CrateIndex>,
) -> BTreeSet<String> {
    let mut names = crate::collect_file_local_names(items);
    for item in items {
        let Item::Use(import) = item else { continue };
        let mut leaves = Vec::new();
        crate::collect_use_leaves(&import.tree, Vec::new(), &mut leaves);
        for leaf in leaves {
            let (path, alias) = leaf.split_once(" as ").unwrap_or((&leaf, ""));
            let local = if alias.is_empty() {
                path.rsplit('.').next().unwrap_or("")
            } else {
                alias
            };
            if local == "*" {
                let shadows = match index {
                    None => true,
                    Some(idx) => idx.glob_import_may_shadow(
                        path,
                        module_dot,
                        &["Fn", "FnMut", "FnOnce", "std", "core"],
                    ),
                };
                if shadows {
                    names.insert("*".to_owned());
                }
                continue;
            }
            match (local, path) {
                ("Fn", "std.ops.Fn" | "core.ops.Fn")
                | ("FnMut", "std.ops.FnMut" | "core.ops.FnMut")
                | ("FnOnce", "std.ops.FnOnce" | "core.ops.FnOnce") => {}
                ("Fn" | "FnMut" | "FnOnce" | "std" | "core", _) => {
                    names.insert(local.to_owned());
                }
                _ => {}
            }
        }
    }
    names
}

impl Emitter {
    /// Emits a full parsed Rust file, preserving inner docs, comments, and item ordering.
    pub fn emit_file(&mut self, file: &syn::File) {
        self.index.overlay_local_file(file);
        let mod_dot = self.file_mod_dot();
        let idx_ref = (!self.index.mod_exported_names.is_empty()).then_some(&self.index);
        self.inline_scope = crate::parent_imports::InlineScope::new_in_mod(&file.items, &mod_dot);
        self.text_bound = into_text::TextBound::for_items_in_module(&file.items, &mod_dot, idx_ref);
        self.shadowed_fn_traits = collect_shadowed_fn_traits(&file.items, &mod_dot, idx_ref);
        self.display_paths = display::paths(&file.items);
        self.text_parsers = from_str::adapters(&file.items);
        self.hasher = hasher::Hasher::for_items(&file.items);
        self.owned_iter = owned_iter::OwnedIter::for_items(&file.items, &self.index);
        self.once_lock_inits = once_static::collect_once_lock_inits_in_items(
            &file.items,
            &self.file_local_names,
            &self.index,
        )
        .into_iter()
        .map(|(k, v)| (k, v.clone()))
        .collect();
        self.once_rewrites = self.once_lock_inits.keys().cloned().collect();
        if !self.index.mod_exported_names.is_empty() {
            self.dispatch.configure(mod_dot, self.index.clone());
        }
        syn::visit::Visit::visit_file(&mut self.dispatch, file);
        if let Some(first) = file.items.first() {
            if self.only_items.is_none() {
                let first_line = item_start_line(first);
                self.flush_comments_before(first_line, true);
                if !self.out.is_empty() && !self.out.ends_with("\n\n") {
                    self.out.push('\n');
                }
            }
        }
        if self.extra_root_mod {
            let root_kw = if self.extra_root_mod_pub {
                "pub mod"
            } else {
                "mod"
            };
            self.out.push_str(&format!("{root_kw} _crate_root\n"));
            if !self.extra_root_reexports.is_empty() {
                self.out.push_str(&format!(
                    "pub use _crate_root.{{{}}}\n",
                    self.extra_root_reexports.join(", ")
                ));
            }
            if !self.extra_root_priv_reexports.is_empty() {
                self.out.push_str(&format!(
                    "use _crate_root.{{{}}}\n",
                    self.extra_root_priv_reexports.join(", ")
                ));
            }
            for (is_pub, m) in self.extra_root_mods.clone() {
                let kw = if is_pub { "pub mod" } else { "mod" };
                let root_p = if self.extra_root_mod_path.is_empty() {
                    "crate._crate_root"
                } else {
                    self.extra_root_mod_path.as_str()
                };
                let path = format!("{root_p}.{m}");
                self.out.push_str(&format!("{kw} {m} {{\n"));
                self.indent += 1;
                let local = std::mem::take(&mut self.file_local_names);
                if !self.emit_glob_modules(&path, true) {
                    self.write_indent();
                    self.out.push_str(&format!("pub use {path}.*\n"));
                }
                self.file_local_names = local;
                self.indent -= 1;
                self.out.push_str("}\n");
            }
            self.out.push('\n');
        }
        if !self.extra_sibling_mods.is_empty() {
            for (is_pub, m) in &self.extra_sibling_mods {
                let kw = if *is_pub { "pub mod" } else { "mod" };
                self.out.push_str(&format!("{kw} {m}\n"));
            }
            self.out.push('\n');
        }
        if !self.extra_header_uses.is_empty() {
            for u in &self.extra_header_uses {
                self.out.push_str(&format!("{u}\n"));
            }
            self.out.push('\n');
        }
        if !self.implicit_dep_mods.is_empty() {
            for dep in &self.implicit_dep_mods {
                self.out.push_str(&format!(
                    "mod {dep} {{\n    pub use {dep}.*\n}}\n"
                ));
            }
            self.out.push('\n');
        }
        let only_set = self.only_items.clone();
        for (idx, item) in file.items.iter().enumerate() {
            if let Some(ref keep) = only_set {
                if !keep.contains(&idx) {
                    let line = item_start_line(item);
                    let _ = self.comments.take_before(line, false);
                    self.consume_item_doc_comments_silent(item);
                    continue;
                }
                let line = item_start_line(item);
                if idx > 0 {
                    self.flush_comments_before(line, false);
                } else {
                    let _ = self.comments.take_before(line, false);
                }
                self.emit_item(item);
                continue;
            }
            if self.skip_root_items.contains(&idx) {
                let line = item_start_line(item);
                let _ = self.comments.take_before(line, false);
                self.consume_item_doc_comments_silent(item);
                continue;
            }
            if idx > 0 {
                let line = item_start_line(item);
                self.flush_comments_before(line, false);
            }
            self.emit_item(item);
        }
        self.emit_float_helpers();
        self.emit_text_helpers();
        self.emit_debug_fmt_helpers();
        self.text_bound.emit(&mut self.out, self.indent);
        self.owned_iter.emit(&mut self.out, self.indent);
        self.hasher.emit(&mut self.out, self.indent);
        if only_set.is_none() {
            self.flush_eof_comments();
        }
    }

    fn consume_item_doc_comments_silent(&mut self, item: &Item) {
        let attrs: &[Attribute] = match item {
            Item::Enum(e) => &e.attrs,
            Item::Struct(s) => &s.attrs,
            Item::Type(t) => &t.attrs,
            Item::Const(c) => &c.attrs,
            Item::Fn(f) => &f.attrs,
            Item::Trait(t) => &t.attrs,
            Item::Mod(m) => &m.attrs,
            Item::Impl(i) => &i.attrs,
            _ => return,
        };
        for attr in attrs {
            if attr.path().is_ident("doc") {
                let mut iter = attr.to_token_stream().into_iter();
                let start_line = iter.next().map_or(0, |t| t.span().start().line);
                let end_line = iter.last().map_or(start_line, |t| t.span().end().line);
                let _ = self.comments.skip_doc_in_range(start_line, end_line);
            }
        }
    }

    /// Emits one Rust top-level or nested item as readable Slime.
    pub fn emit_item(&mut self, item: &Item) {
        self.emit_scoped_item(item, false);
    }

    // Only module items can be shared through an extracted module. Slime
    // block items remain lexical even when Rust spells a visibility there.
    pub(crate) fn emit_scoped_item(&mut self, item: &Item, in_block: bool) {
        match item {
            Item::Use(iu) => self.emit_use(iu),
            Item::Mod(im) => self.emit_mod(im),
            Item::Const(ic) => {
                let line = ic.const_token.span.start().line;
                self.emit_doc_attrs(&ic.attrs);
                self.emit_non_test_cfg(&ic.attrs, line);
                let raw_const_name = ic.ident.to_string();
                let name = if raw_const_name == "_" {
                    self.obligation_counter += 1;
                    format!("_const_assert_{}", self.obligation_counter)
                } else {
                    escape_ident(&raw_const_name)
                };
                let ty = translate_type(&ic.ty, self.self_ty_name.as_deref());
                if let Some((code, msg)) = ty.note {
                    self.flag(code, line, msg);
                }
                let val = {
                    let prev_const = self.in_const_expr;
                    self.in_const_expr = true;
                    let v = self.render_expr(&ic.expr);
                    self.in_const_expr = prev_const;
                    v
                };
                self.flush_pending_obligations();
                self.write_indent();
                if !in_block { self.emit_vis_named(&ic.vis, &name); }
                self.out.push_str(&format!("const {name}: {} = {val}\n", ty.text));
            }
            Item::Static(ist) => {
                self.emit_doc_attrs(&ist.attrs);
                let line = ist.static_token.span.start().line;
                self.emit_non_test_cfg(&ist.attrs, line);
                let name = escape_ident(&ist.ident.to_string());
                if !matches!(ist.mutability, syn::StaticMutability::Mut(_)) {
                    let mut forbidden = BTreeSet::new();
                    if in_block {
                        for scope in &self.local_types {
                            forbidden.extend(scope.keys().cloned());
                        }
                    }
                    let plan_owned = {
                        let once_refs: std::collections::BTreeMap<String, &syn::Expr> = self
                            .once_lock_inits
                            .iter()
                            .map(|(k, v)| (k.clone(), v))
                            .collect();
                        once_static::plan_static_item(
                            ist,
                            &once_refs,
                            &self.file_local_names,
                            &forbidden,
                            &self.index,
                        )
                        .map(|plan| match plan {
                            once_static::OnceStaticPlan::LazyLock { inner_ty, init } => {
                                (inner_ty.clone(), init.clone(), false, true)
                            }
                            once_static::OnceStaticPlan::OnceLock { inner_ty, init } => {
                                (inner_ty.clone(), init.clone(), true, false)
                            }
                            once_static::OnceStaticPlan::PlainNonConst { ty, init } => {
                                (ty.clone(), init.clone(), false, false)
                            }
                        })
                    };
                    if let Some((ty_ast, init_ast, is_once_lock, is_lazy)) = plan_owned {
                        let ty = translate_type(&ty_ast, self.self_ty_name.as_deref()).text;
                        let val = self.render_expr(&init_ast);
                        if is_once_lock {
                            self.once_rewrites.insert(name.clone());
                        }
                        if is_lazy {
                            self.lazy_deref_names.insert(name.clone());
                        }
                        self.flush_pending_obligations();
                        self.write_indent();
                        self.out.push_str("@once\n");
                        self.write_indent();
                        if !in_block { self.emit_vis_named(&ist.vis, &name); }
                        self.out.push_str(&format!("const {name}: {ty} = {val}\n"));
                        return;
                    }
                }
                if matches!(ist.mutability, syn::StaticMutability::Mut(_)) {
                    let ob = obligation_for_static_mut(ist, &mut self.obligation_counter);
                    self.emit_obligations(vec![ob]);
                    self.flag("M_STATIC_MUT", line, "`static mut` converted to trusted obligation");
                } else {
                    self.flag("M_STATIC", line, "Rust `static` mapped to Slime `const`");
                }
                let ty = translate_type(&ist.ty, self.self_ty_name.as_deref()).text;
                let val = self.render_expr(&ist.expr);
                self.flush_pending_obligations();
                self.write_indent();
                if !in_block { self.emit_vis_named(&ist.vis, &name); }
                self.out.push_str(&format!("const {name}: {ty} = {val}\n"));
            }
            Item::Type(it) => {
                let line = it.type_token.span.start().line;
                self.emit_doc_attrs(&it.attrs);
                self.emit_non_test_cfg(&it.attrs, line);
                self.write_indent();
                let name = escape_ident(&it.ident.to_string());
                self.emit_vis_named(&it.vis, &name);
                let gens = translate_generic_params(&it.generics, self.self_ty_name.as_deref());
                let ty = translate_type(&it.ty, self.self_ty_name.as_deref());
                if let Some((code, msg)) = ty.note {
                    self.flag(code, line, msg);
                }
                self.out.push_str(&format!("type {name}{gens} = {}\n", ty.text));
            }
            Item::Struct(is) => self.emit_struct(is),
            Item::Enum(ie) => self.emit_enum(ie),
            Item::Trait(tr) => self.emit_trait(tr),
            Item::Impl(imp) => self.emit_impl(imp),
            Item::Fn(func) => self.emit_fn(func, None, in_block),
            Item::ForeignMod(fm) => {
                let line = fm.abi.extern_token.span.start().line;
                let obs = obligations_for_foreign_mod(fm, &mut self.obligation_counter);
                self.emit_obligations(obs);
                let abi = fm
                    .abi
                    .name
                    .as_ref()
                    .map(|n| n.value().to_ascii_lowercase())
                    .unwrap_or_else(|| "c".to_owned());
                for fi in &fm.items {
                    match fi {
                        syn::ForeignItem::Fn(ff) => {
                            self.emit_doc_attrs(&ff.attrs);
                            self.write_indent();
                            self.out.push_str(&format!("extern \"{abi}\" "));
                            let _ = self.emit_fn_sig(&ff.sig, false);
                            self.out.push('\n');
                            self.flag("M_EXTERN_FN", line, format!("extern fn `{}` requires `trusted = true` boundary", ff.sig.ident));
                        }
                        syn::ForeignItem::Static(fs) => {
                            self.emit_doc_attrs(&fs.attrs);
                            let name = escape_ident(&fs.ident.to_string());
                            let ty = translate_type(&fs.ty, None).text;
                            let mut_kw = if matches!(fs.mutability, syn::StaticMutability::Mut(_)) { "mut " } else { "" };
                            self.write_indent();
                            self.out.push_str(&format!("// extern \"{abi}\" static {mut_kw}{name}: {ty}\n"));
                            self.flag("M_EXTERN_STATIC", line, format!("extern static `{name}` requires `trusted = true` C shim"));
                        }
                        syn::ForeignItem::Type(ft) => {
                            self.emit_doc_attrs(&ft.attrs);
                            let name = escape_ident(&ft.ident.to_string());
                            self.write_indent();
                            self.out.push_str(&format!("// extern \"{abi}\" type {name}\n"));
                            self.flag("M_EXTERN_ITEM", line, format!("extern type `{name}` requires opaque handle wrapper"));
                        }
                        _ => {
                            self.flag("M_EXTERN_ITEM", line, "unhandled foreign item in extern block");
                        }
                    }
                }
            }
            Item::Macro(im) => {
                if im.mac.path.is_ident("macro_rules") {
                    let name = im.ident.as_ref().map(|i| i.to_string()).unwrap_or_default();
                    self.write_indent();
                    self.out.push_str(&format!("// macro_rules! {name} expanded locally into plain Slime\n"));
                } else {
                    let line = im.mac.bang_token.span.start().line;
                    self.write_indent();
                    let rendered = self.render_macro(&im.mac, line);
                    let trimmed = rendered.strip_suffix(" */ ()").map(|p| format!("{p} */")).unwrap_or(rendered);
                    self.out.push_str(&trimmed);
                    self.out.push('\n');
                }
            }
            Item::ExternCrate(_) => {}
            other => {
                let line = item_start_line(other);
                self.flag("M_UNSUPPORTED_ITEM", line, "untranslated Rust item");
                self.write_indent();
                self.out.push_str(&format!("// untranslated item: {}\n", truncate_one_line(&other.to_token_stream().to_string(), 80)));
            }
        }
        self.flush_pending_obligations();
        self.out.push('\n');
    }

    fn emit_use(&mut self, iu: &ItemUse) {
        self.emit_doc_attrs(&iu.attrs);
        let mut lines = Vec::new();
        flatten_use_tree_with_mods(&iu.tree, Vec::new(), &mut lines, self.is_root_file, &self.known_modules);
        for line in lines {
            if line.ends_with(" as _") || line == "_" {
                self.write_indent();
                self.out.push_str(&format!("// rust trait-in-scope import omitted: {line}\n"));
                continue;
            }
            if is_omitted_rust_std_import(&line) {
                self.write_indent();
                self.out.push_str(&format!("// rust import omitted: {line}\n"));
                continue;
            }
            if !self.is_root_file && line == "super.*" {
                if let Some(expanded) = self.super_glob_lines.clone() {
                    for exp_line in expanded {
                        if let Some((alias, target_mod)) = self.match_module_reexport(&exp_line) {
                            if !self.file_local_names.contains(&alias) {
                                self.write_indent();
                                self.emit_vis(&iu.vis);
                                self.out.push_str(&format!("mod {alias} {{\n"));
                                self.indent += 1;
                                self.write_indent();
                                self.out.push_str(&format!("pub use crate.{target_mod}.*\n"));
                                self.indent = self.indent.saturating_sub(1);
                                self.write_indent();
                                self.out.push_str("}\n");
                                self.file_local_names.insert(alias);
                                continue;
                            }
                        }
                        self.write_indent();
                        self.emit_vis(&iu.vis);
                        self.out.push_str(&format!("use {exp_line}\n"));
                    }
                    continue;
                }
            }
            let expanded_priv_lines = {
                let mut tmp = if !self.is_root_file && !self.parent_private_imports.is_empty() {
                    if let Some(inner) = line.strip_prefix("super.{").and_then(|s| s.strip_suffix('}')) {
                        let mut rewritten_priv = Vec::new();
                        let mut kept_super = Vec::new();
                        for part in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            let base_name = part.split_once(" as ").map_or(part, |(p, _)| p.trim());
                            if let Some(target) = self.parent_private_imports.get(base_name) {
                                let entry = if let Some((_, alias)) = part.split_once(" as ") {
                                    let tgt_base = target.split_once(" as ").map_or(target.as_str(), |(p, _)| p.trim());
                                    format!("{tgt_base} as {}", alias.trim())
                                } else {
                                    target.clone()
                                };
                                rewritten_priv.push(entry);
                            } else {
                                kept_super.push(part.to_owned());
                            }
                        }
                        if !rewritten_priv.is_empty() {
                            if !kept_super.is_empty() {
                                rewritten_priv.push(format!("super.{{{}}}", kept_super.join(", ")));
                            }
                            rewritten_priv
                        } else {
                            vec![line]
                        }
                    } else if let Some(name) = line.strip_prefix("super.") {
                        if !name.contains('.') && name != "*" {
                            if let Some(target) = self.parent_private_imports.get(name) {
                                vec![target.clone()]
                            } else {
                                vec![line]
                            }
                        } else {
                            vec![line]
                        }
                    } else {
                        vec![line]
                    }
                } else {
                    vec![line]
                };
                // Split grouped `use mod.{a, b}` when any member names a known module so Slime gets a `mod` shim.
                let mut split_out = Vec::new();
                for entry in tmp.drain(..) {
                    if let Some((prefix, rest)) = entry.split_once(".{") {
                        if let Some(inner) = rest.strip_suffix('}') {
                            let mut mod_entries = Vec::new();
                            let mut item_entries = Vec::new();
                            for part in inner.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                                let cand = format!("{prefix}.{part}");
                                if self.match_module_reexport(&cand).is_some() {
                                    mod_entries.push(cand);
                                } else {
                                    item_entries.push(part.to_owned());
                                }
                            }
                            if !mod_entries.is_empty() {
                                if !item_entries.is_empty() {
                                    split_out.push(format!("{prefix}.{{{}}}", item_entries.join(", ")));
                                }
                                split_out.extend(mod_entries);
                                continue;
                            }
                        }
                    }
                    split_out.push(entry);
                }
                split_out
            };
            for line in expanded_priv_lines {
            // Rewrite root-level `use crate.submod...` to `use submod...` to prevent `crate -> crate` self-cycles.
            let line = if self.is_root_file {
                if let Some(rest) = line.strip_prefix("crate.") {
                    let first = rest.split(['.', ' ']).next().unwrap_or(rest);
                    if self.known_modules.contains(first) || self.file_local_names.contains(first) {
                        rest.to_owned()
                    } else {
                        line
                    }
                } else {
                    line
                }
            } else {
                line
            };
            // First rewrite `crate.<sym>` imports targeting extracted `_crate_root` items/modules,
            // then emit a forwarding shim module if the rewritten path names a known module.
            for rewritten in self.rewrite_crate_use(&line) {
                if is_omitted_rust_std_import(&rewritten) {
                    self.write_indent();
                    self.out.push_str(&format!("// rust import omitted: {rewritten}\n"));
                    continue;
                }
                if let Some(path) = rewritten.strip_suffix(".*") {
                    if self.emit_glob_modules(path, !matches!(iu.vis, Visibility::Inherited)) {
                        continue;
                    }
                    let leaf = path.rsplit('.').next().unwrap_or(path);
                    let root = path.split('.').next().unwrap_or(path);
                    let is_crate_rel = (path.starts_with("crate.")
                        || path.starts_with("self.")
                        || path.starts_with("super.")
                        || self.file_local_names.contains(root)
                        || self.known_modules.contains(root))
                        && !self.known_modules.contains(path)
                        && !self.known_modules.contains(path.strip_prefix("crate.").unwrap_or(path))
                        && !path.starts_with("std.")
                        && !path.starts_with("core.")
                        && !path.starts_with("alloc.");
                    if is_crate_rel {
                        if let Some(Some(variants)) = self.index.enum_variant_lists.get(leaf).cloned() {
                            if !variants.is_empty() {
                                for v in variants {
                                    if !self.enum_explicit_variants.contains(&v) {
                                        self.enum_glob_variants
                                            .entry(v.clone())
                                            .or_insert_with(|| format!("{leaf}.{v}"));
                                    }
                                }
                                self.write_indent();
                                self.out.push_str(&format!("// rust enum-glob import expanded: {rewritten}\n"));
                                continue;
                            }
                        }
                    }
                }
                if matches!(iu.vis, Visibility::Inherited) {
                    if let Some((enum_path, rest)) = rewritten.split_once(".{") {
                        if let Some(inner) = rest.strip_suffix('}') {
                            let leaf = enum_path.rsplit('.').next().unwrap_or(enum_path);
                            let root = enum_path.split('.').next().unwrap_or(enum_path);
                            let is_crate_rel = (enum_path.starts_with("crate.")
                                || enum_path.starts_with("self.")
                                || enum_path.starts_with("super.")
                                || self.file_local_names.contains(root)
                                || self.known_modules.contains(root))
                                && !self.known_modules.contains(enum_path)
                                && !self.known_modules.contains(enum_path.strip_prefix("crate.").unwrap_or(enum_path))
                                && !enum_path.starts_with("std.")
                                && !enum_path.starts_with("core.")
                                && !enum_path.starts_with("alloc.");
                            if is_crate_rel {
                                if let Some(Some(variants)) = self.index.enum_variant_lists.get(leaf).cloned() {
                                    let parts: Vec<&str> = inner.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
                                    let all_vars = !parts.is_empty() && parts.iter().all(|p| {
                                        let orig = p.split_once(" as ").map_or(*p, |(s, _)| s.trim());
                                        variants.iter().any(|v| v == orig)
                                    });
                                    if all_vars {
                                        for p in &parts {
                                            let (orig, alias) = p.split_once(" as ").map_or((*p, *p), |(s, a)| (s.trim(), a.trim()));
                                            self.enum_glob_variants.insert(alias.to_owned(), format!("{leaf}.{orig}"));
                                            self.enum_explicit_variants.insert(alias.to_owned());
                                        }
                                        self.write_indent();
                                        self.out.push_str(&format!("// rust enum-variant import expanded: {rewritten}\n"));
                                        continue;
                                    }
                                }
                            }
                            for raw in inner.split(',') {
                                let p = raw.trim();
                                if !p.is_empty() && !p.contains('{') && p != "*" {
                                    let alias = p.split_once(" as ").map_or(p, |(_, a)| a.trim());
                                    if let Some(local) = alias.rsplit('.').next() {
                                        self.enum_glob_variants.remove(local);
                                        self.enum_explicit_variants.insert(local.to_owned());
                                    }
                                }
                            }
                        }
                    } else if let Some((enum_path, var_part)) = rewritten.rsplit_once('.') {
                        if !var_part.contains('{') && var_part != "*" {
                            let leaf = enum_path.rsplit('.').next().unwrap_or(enum_path);
                            let root = enum_path.split('.').next().unwrap_or(enum_path);
                            let (orig, alias) = var_part.split_once(" as ").map_or((var_part, var_part), |(s, a)| (s.trim(), a.trim()));
                            let is_crate_rel = (enum_path.starts_with("crate.")
                                || enum_path.starts_with("self.")
                                || enum_path.starts_with("super.")
                                || self.file_local_names.contains(root)
                                || self.known_modules.contains(root))
                                && !self.known_modules.contains(enum_path)
                                && !self.known_modules.contains(enum_path.strip_prefix("crate.").unwrap_or(enum_path))
                                && !enum_path.starts_with("std.")
                                && !enum_path.starts_with("core.")
                                && !enum_path.starts_with("alloc.");
                            if is_crate_rel {
                                if let Some(Some(variants)) = self.index.enum_variant_lists.get(leaf).cloned() {
                                    if variants.iter().any(|v| v == orig) {
                                        self.enum_glob_variants.insert(alias.to_owned(), format!("{leaf}.{orig}"));
                                        self.enum_explicit_variants.insert(alias.to_owned());
                                        self.write_indent();
                                        self.out.push_str(&format!("// rust enum-variant import expanded: {rewritten}\n"));
                                        continue;
                                    }
                                }
                            }
                            self.enum_glob_variants.remove(alias);
                            self.enum_explicit_variants.insert(alias.to_owned());
                        }
                    }
                }
                if let Some((alias, target_mod)) = self.match_module_reexport(&rewritten) {
                    if !self.file_local_names.contains(&alias) {
                        self.write_indent();
                        self.emit_vis(&iu.vis);
                        self.out.push_str(&format!("mod {alias} {{\n"));
                        self.indent += 1;
                        self.write_indent();
                        // Inside a shim module, `pub use` is required so Slime publishes `alias.*`
                        // to the enclosing scope; `self.emit_vis(&iu.vis)` controls external export.
                        self.out.push_str(&format!("pub use crate.{target_mod}.*\n"));
                        self.indent = self.indent.saturating_sub(1);
                        self.write_indent();
                        self.out.push_str("}\n");
                        self.file_local_names.insert(alias.clone());
                        self.local_mod_aliases.insert(alias, target_mod);
                        continue;
                    }
                }
                self.write_indent();
                self.emit_vis(&iu.vis);
                self.out.push_str(&format!("use {rewritten}\n"));
            }
            }
        }
    }

    // Return true only when the forwarded names exhaust the glob.
    fn emit_glob_modules(&mut self, path: &str, public: bool) -> bool {
        let Some(local) = path.strip_prefix("crate.") else { return false };
        let original = if self.index.glob_modules.contains_key(local) {
            local.to_owned()
        } else {
            local.strip_prefix("_crate_root.").unwrap_or(local).replacen("._crate_root.", ".", 1)
        };
        let Some(surface) = self.index.glob_modules.get(&original).cloned() else {
            return false;
        };
        let visibility = if public { "pub " } else { "" };
        for (name, target) in surface.modules {
            if self.file_local_names.insert(name.clone()) {
                self.write_indent();
                self.out.push_str(&format!("{visibility}mod {name} {{ pub use crate.{target}.* }}\n"));
            }
        }
        !surface.has_items
    }

    fn match_module_reexport(&self, line: &str) -> Option<(String, String)> {
        if self.known_modules.is_empty() || line.contains('{') || line.ends_with(".*") {
            return None;
        }
        let (raw_path, alias_opt) = match line.split_once(" as ") {
            Some((p, a)) => (p.trim(), Some(a.trim())),
            None => (line.trim(), None),
        };
        let resolved = if let Some(rest) = raw_path.strip_prefix("crate.") {
            rest.to_owned()
        } else if let Some(target) = self.local_mod_aliases.get(raw_path) {
            target.clone()
        } else if let Some(rest) = raw_path.strip_prefix("super.") {
            let cur = self.module_path.split_once("::").map_or("", |(_, tail)| tail);
            let mut segs: Vec<&str> = if cur.is_empty() {
                Vec::new()
            } else {
                cur.split("::").collect()
            };
            let mut rem = rest;
            let _ = segs.pop();
            while let Some(next) = rem.strip_prefix("super.") {
                let _ = segs.pop();
                rem = next;
            }
            if segs.is_empty() {
                rem.to_owned()
            } else {
                format!("{}.{rem}", segs.join("."))
            }
        } else {
            let first = raw_path.split('.').next().unwrap_or(raw_path);
            if let Some(target) = self.local_mod_aliases.get(first) {
                match raw_path.strip_prefix(first).and_then(|t| t.strip_prefix('.')) {
                    Some(tail) => format!("{target}.{tail}"),
                    None => target.clone(),
                }
            } else {
                let cur = self.module_path.split_once("::").map_or("", |(_, tail)| tail);
                if cur.is_empty() {
                    if self.dep_names.contains(first) {
                        return None;
                    }
                    raw_path.to_owned()
                } else {
                    let rel = format!("{}.{raw_path}", cur.replace("::", "."));
                    if self.known_modules.contains(&rel) {
                        rel
                    } else {
                        return None;
                    }
                }
            }
        };
        if !self.known_modules.contains(&resolved) {
            return None;
        }
        let alias = alias_opt
            .or_else(|| resolved.rsplit('.').next())
            .map(str::to_owned)?;
        if alias == "_" || alias.is_empty() {
            return None;
        }
        Some((alias, resolved))
    }

    fn rewrite_crate_use(&self, line: &str) -> Vec<String> {
        if self.crate_use_rewrites.is_empty() {
            return vec![line.to_owned()];
        }
        let (out_root, lookup_root, rest): (String, String, &str) =
            if let Some(r) = line.strip_prefix("crate.") {
                ("crate".to_owned(), String::new(), r)
            } else if let Some(mut rem) = line.strip_prefix("super.") {
                let cur = self.module_path.split_once("::").map_or("", |(_, tail)| tail);
                let mut segs: Vec<&str> = if cur.is_empty() {
                    Vec::new()
                } else {
                    cur.split("::").collect()
                };
                if segs.pop().is_none() {
                    return vec![line.to_owned()];
                }
                let mut out_pfx = String::from("super");
                while let Some(next) = rem.strip_prefix("super.") {
                    if segs.pop().is_none() {
                        return vec![line.to_owned()];
                    }
                    out_pfx.push_str(".super");
                    rem = next;
                }
                (out_pfx, segs.join("."), rem)
            } else if self.is_root_file
                && !self
                    .dep_names
                    .contains(line.split(['.', ' ']).next().unwrap_or(line))
            {
                (String::new(), String::new(), line)
            } else {
                return vec![line.to_owned()];
            };
        let group = if let Some(inner) = rest.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(("", inner))
        } else if let Some((pfx, inner)) = rest.split_once(".{") {
            inner.strip_suffix('}').map(|g| (pfx, g))
        } else {
            None
        };
        if let Some((prefix, group_tail)) = group {
            let mut unchanged = Vec::new();
            let mut rewritten = Vec::new();
            let full_lookup_pfx = match (lookup_root.is_empty(), prefix.is_empty()) {
                (true, true) => String::new(),
                (true, false) => prefix.to_owned(),
                (false, true) => lookup_root.clone(),
                (false, false) => format!("{lookup_root}.{prefix}"),
            };
            for part in group_tail.split(',') {
                let p = part.trim();
                let (sym, alias) = match p.split_once(" as ") {
                    Some((s, a)) => (s.trim(), Some(a.trim())),
                    None => (p, None),
                };
                let lookup_key = if full_lookup_pfx.is_empty() {
                    sym.to_owned()
                } else {
                    format!("{full_lookup_pfx}.{sym}")
                };
                if let Some((key, target)) = self.chain_crate_use_rewrite(&lookup_key) {
                    let _ = key;
                    if let Some(a) = alias {
                        let source = target.split_once(" as ").map_or(target.as_str(), |(s, _)| s);
                        rewritten.push(format!("{source} as {a}"));
                    } else {
                        rewritten.push(target);
                    }
                } else {
                    unchanged.push(p.to_owned());
                }
            }
            let mut out = Vec::new();
            if !unchanged.is_empty() {
                let base = match (out_root.is_empty(), prefix.is_empty()) {
                    (true, true) => String::new(),
                    (true, false) => prefix.to_owned(),
                    (false, true) => out_root,
                    (false, false) => format!("{out_root}.{prefix}"),
                };
                if base.is_empty() {
                    if unchanged.len() == 1 {
                        out.push(unchanged[0].clone());
                    } else {
                        out.push(format!("{{{}}}", unchanged.join(", ")));
                    }
                } else if unchanged.len() == 1 {
                    out.push(format!("{base}.{}", unchanged[0]));
                } else {
                    out.push(format!("{base}.{{{}}}", unchanged.join(", ")));
                }
            }
            out.extend(rewritten);
            return out;
        }
        let (path_part, alias) = match rest.split_once(" as ") {
            Some((s, a)) => (s.trim(), Some(a.trim())),
            None => (rest.trim(), None),
        };
        let lookup_path = if lookup_root.is_empty() {
            path_part.to_owned()
        } else {
            format!("{lookup_root}.{path_part}")
        };
        let best_match = self.chain_crate_use_rewrite_prefix(&lookup_path);
        if let Some((key, target)) = best_match {
            if target.is_empty() && key.ends_with(".*") {
                // The entire glob is shadowed by explicit bindings.
                return Vec::new();
            }
            let tail = lookup_path.strip_prefix(&key).and_then(|t| t.strip_prefix('.'));
            let target_s = if tail.is_some() || alias.is_some() {
                target.split_once(" as ").map_or(target.as_str(), |(s, _)| s)
            } else {
                target.as_str()
            };
            return match (tail, alias) {
                (Some(t), Some(a)) => vec![format!("{target_s}.{t} as {a}")],
                (Some(t), None) => vec![format!("{target_s}.{t}")],
                (None, Some(a)) => vec![format!("{target_s} as {a}")],
                (None, None) => vec![target_s.to_owned()],
            };
        }
        vec![line.to_owned()]
    }

    fn chain_crate_use_rewrite(&self, key: &str) -> Option<(String, String)> {
        let mut cur = self.crate_use_rewrites.get(key)?.clone();
        for _ in 0..8 {
            let next_key = cur.strip_prefix("crate.").unwrap_or(cur.as_str());
            let Some(next) = self.crate_use_rewrites.get(next_key) else {
                break;
            };
            if next == &cur {
                break;
            }
            cur = next.clone();
        }
        Some((key.to_owned(), cur))
    }

    fn chain_crate_use_rewrite_prefix(&self, lookup_path: &str) -> Option<(String, String)> {
        let (key, target) = crate::lookup_crate_use_rewrite(lookup_path, &self.crate_use_rewrites)?;
        let key_s = key.to_owned();
        let mut cur = target.to_owned();
        for _ in 0..8 {
            let next_key = cur.strip_prefix("crate.").unwrap_or(cur.as_str());
            let Some(next) = self.crate_use_rewrites.get(next_key) else {
                break;
            };
            if next == &cur {
                break;
            }
            cur = next.clone();
        }
        Some((key_s, cur))
    }

    fn emit_mod(&mut self, im: &ItemMod) {
        let is_cfg_test = has_cfg_test(&im.attrs);
        let line = im.mod_token.span.start().line;
        self.emit_doc_attrs(&im.attrs);
        self.emit_non_test_cfg(&im.attrs, line);
        let name = escape_ident(&im.ident.to_string());
        if let Some((_, items)) = &im.content {
            let was_root = std::mem::replace(&mut self.is_root_file, false);
            let path_len = self.module_path.len();
            self.module_path.push_str("::");
            self.module_path.push_str(&name);
            let (scope, inherited) = self.inline_scope.child(items);
            let inherited = inherited.map(|lines| {
                lines.into_iter().flat_map(|line| self.rewrite_crate_use(&line)).collect()
            });
            let parent_priv = self.inline_scope.private.clone();
            let parent_priv_saved = std::mem::replace(&mut self.parent_private_imports, parent_priv);
            let parent_scope = std::mem::replace(&mut self.inline_scope, scope);
            let parent_glob = std::mem::replace(&mut self.super_glob_lines, inherited);
            let parent_names = std::mem::replace(&mut self.file_local_names, crate::collect_file_local_names(items));
            let parent_hasher = std::mem::replace(&mut self.hasher, hasher::Hasher::for_items(items));
            let parent_iter = std::mem::replace(&mut self.owned_iter, owned_iter::OwnedIter::for_items(items, &self.index));
            let parent_parsers = std::mem::replace(&mut self.text_parsers, from_str::adapters(items));
            let parent_display = std::mem::replace(&mut self.display_paths, display::paths(items));
            let child_dot = self.file_mod_dot();
            let child_idx = (!self.index.mod_exported_names.is_empty()).then_some(&self.index);
            let parent_text = std::mem::replace(
                &mut self.text_bound,
                into_text::TextBound::for_items_in_module(items, &child_dot, child_idx),
            );
            let parent_fn_shadows = std::mem::replace(
                &mut self.shadowed_fn_traits,
                collect_shadowed_fn_traits(items, &child_dot, child_idx),
            );
            let parent_casts = std::mem::take(&mut self.float_casts);
            let parent_helpers = std::mem::take(&mut self.text_helpers);
            let parent_debug_fmt = std::mem::take(&mut self.debug_fmt);
            let child_once_inits: std::collections::BTreeMap<String, syn::Expr> =
                once_static::collect_once_lock_inits_in_items(
                    items,
                    &self.file_local_names,
                    &self.index,
                )
                .into_iter()
                .map(|(k, v)| (k, v.clone()))
                .collect();
            let child_once_rewrites: BTreeSet<String> = child_once_inits.keys().cloned().collect();
            let parent_once_inits = std::mem::replace(&mut self.once_lock_inits, child_once_inits);
            let parent_once_rewrites = std::mem::replace(&mut self.once_rewrites, child_once_rewrites);
            let parent_lazy_derefs = std::mem::take(&mut self.lazy_deref_names);
            let parent_enum_globs = std::mem::take(&mut self.enum_glob_variants);
            let parent_enum_explicit = std::mem::take(&mut self.enum_explicit_variants);
            let prev_test = self.in_test_context;
            if is_cfg_test {
                self.in_test_context = true;
            }
            self.write_indent();
            self.emit_vis(&im.vis);
            self.out.push_str(&format!("mod {name} {{\n"));
            self.indent += 1;
            for sub in items {
                let line = item_start_line(sub);
                self.flush_comments_before(line, false);
                self.emit_item(sub);
            }
            self.emit_float_helpers();
            self.emit_text_helpers();
            self.emit_debug_fmt_helpers();
            self.text_bound.emit(&mut self.out, self.indent);
            self.owned_iter.emit(&mut self.out, self.indent);
            self.hasher.emit(&mut self.out, self.indent);
            self.hasher = parent_hasher;
            self.owned_iter = parent_iter;
            self.text_bound = parent_text;
            self.shadowed_fn_traits = parent_fn_shadows;
            self.float_casts = parent_casts;
            self.text_helpers = parent_helpers;
            self.debug_fmt = parent_debug_fmt;
            self.once_lock_inits = parent_once_inits;
            self.once_rewrites = parent_once_rewrites;
            self.lazy_deref_names = parent_lazy_derefs;
            self.enum_glob_variants = parent_enum_globs;
            self.enum_explicit_variants = parent_enum_explicit;
            self.display_paths = parent_display;
            self.text_parsers = parent_parsers;
            self.file_local_names = parent_names;
            self.inline_scope = parent_scope;
            self.parent_private_imports = parent_priv_saved;
            self.super_glob_lines = parent_glob;
            self.module_path.truncate(path_len);
            self.is_root_file = was_root;
            let end_line = im
                .content
                .as_ref()
                .map_or(0, |(b, _)| b.span.close().start().line);
            self.flush_comments_before(end_line, false);
            self.indent = self.indent.saturating_sub(1);
            self.write_indent();
            self.out.push_str("}\n");
            self.in_test_context = prev_test;
        } else {
            self.write_indent();
            if self.indent == 0
                && !matches!(im.vis, Visibility::Public(_))
                && self.extra_pub_mods.contains(&name)
            {
                self.out.push_str("pub ");
            } else {
                self.emit_vis(&im.vis);
            }
            self.out.push_str(&format!("mod {name}\n"));
        }
    }

    fn emit_struct(&mut self, is: &ItemStruct) {
        let line = is.struct_token.span.start().line;
        self.emit_doc_attrs(&is.attrs);
        let derives = collect_derives(&is.attrs);
        let sname = escape_ident(&is.ident.to_string());
        let has_lt = has_lifetime_params(&is.generics) || fields_have_borrowed(&is.fields);
        let has_unsupported_derive_field = fields_block_slime_derive(&is.fields, &is.ident.to_string());

        let mut slime_derives = Vec::new();
        let mut emit_copy = false;
        let mut emit_default_impl = false;
        for d in &derives {
            match d.as_str() {
                "Copy" if !has_lt => emit_copy = true,
                "Clone" | "PartialEq" => {
                    if has_unsupported_derive_field || has_lt {
                        self.flag("M_DERIVE_UNSUPPORTED", line, format!("`@derive({d})` deferred on `{sname}` due to Box/Map/Set/view/recursive field"));
                        self.write_indent();
                        self.out.push_str(&format!("// deferred derive({d}): unsupported or recursive field shape\n"));
                    } else {
                        slime_derives.push(d.as_str());
                    }
                }
                "Default" => emit_default_impl = true,
                "Debug" | "Eq" | "Ord" | "PartialOrd" | "Hash" => {
                    self.write_indent();
                    self.out.push_str(&format!("// derive({d}) omitted (Slime built-ins or explicit impl)\n"));
                }
                other => {
                    self.flag("M_DERIVE_CUSTOM", line, format!("custom derive `{other}` requires `@derive_fn` or manual impl"));
                    self.write_indent();
                    self.out.push_str(&format!("// custom derive({other})\n"));
                }
            }
        }
        self.emit_non_test_cfg(&is.attrs, line);
        if emit_copy {
            self.write_indent();
            self.out.push_str("@copy\n");
        }
        if !slime_derives.is_empty() {
            self.write_indent();
            self.out.push_str(&format!("@derive({})\n", slime_derives.join(", ")));
        }

        if has_lt {
            self.view_types.insert(sname.clone());
        }
        self.write_indent();
        self.emit_vis(&is.vis);
        if has_lt {
            self.out.push_str("view ");
        }
        let gens = translate_generic_params(&is.generics, Some(&sname));
        let wc = translate_where_clause(is.generics.where_clause.as_ref(), Some(&sname));
        match &is.fields {
            Fields::Named(named) => {
                self.out.push_str(&format!("struct {sname}{gens}{wc} {{\n"));
                self.indent += 1;
                for f in &named.named {
                    let fline = f.colon_token.as_ref().map_or(line, |t| t.span.start().line);
                    self.flush_comments_before(first_token_line(f, fline), false);
                    self.emit_doc_attrs(&f.attrs);
                    self.write_indent();
                    self.emit_vis(&f.vis);
                    let fname = f
                        .ident
                        .as_ref()
                        .map(|i| escape_ident(&i.to_string()))
                        .unwrap_or_else(|| "_".to_owned());
                    let fty = translate_type(&f.ty, Some(&sname));
                    if let Some((code, msg)) = fty.note {
                        self.flag(code, fline, msg);
                    }
                    self.out.push_str(&format!("{fname}: {},\n", fty.text));
                }
                self.indent = self.indent.saturating_sub(1);
                self.write_indent();
                self.out.push_str("}\n");
            }
            Fields::Unnamed(unnamed) => {
                let mut fparts = Vec::new();
                for f in &unnamed.unnamed {
                    let vis = match f.vis {
                        Visibility::Public(_) => "pub ",
                        _ => "",
                    };
                    let fty = translate_type(&f.ty, Some(&sname));
                    if let Some((code, msg)) = fty.note {
                        self.flag(code, line, msg);
                    }
                    fparts.push(format!("{vis}{}", fty.text));
                }
                self.out.push_str(&format!("struct {sname}{gens}{wc}({})\n", fparts.join(", ")));
            }
            Fields::Unit => {
                self.out.push_str(&format!("struct {sname}{gens}{wc} {{}}\n"));
            }
        }

        if emit_default_impl {
            self.emit_default_impl_for_struct(&sname, &is.generics, &is.fields);
        }
    }

    fn emit_default_impl_for_struct(&mut self, sname: &str, generics: &syn::Generics, fields: &Fields) {
        let Fields::Named(named) = fields else {
            return;
        };
        let mut inits = Vec::new();
        for f in &named.named {
            let fname = f
                .ident
                .as_ref()
                .map(|i| escape_ident(&i.to_string()))
                .unwrap_or_default();
            let fty = translate_type(&f.ty, Some(sname)).text;
            let Some(def) = default_expr_for_ty(&fty) else {
                return;
            };
            inits.push(format!("{fname}: {def}"));
        }
        let gen_decl = translate_generic_params(generics, Some(sname));
        let gen_args = strip_bounds_from_generics(generics, sname);
        let wc = translate_where_clause(generics.where_clause.as_ref(), Some(sname));
        self.out.push('\n');
        self.write_indent();
        self.out.push_str(&format!("impl{gen_decl} {sname}{gen_args}{wc} {{\n"));
        self.indent += 1;
        self.write_indent();
        self.out.push_str(&format!("pub fn default() -> {sname}{gen_args} {{\n"));
        self.indent += 1;
        self.write_indent();
        self.out.push_str(&format!("{sname} {{ {} }}\n", inits.join(", ")));
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push_str("}\n");
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn emit_enum(&mut self, ie: &ItemEnum) {
        let line = ie.enum_token.span.start().line;
        self.emit_doc_attrs(&ie.attrs);
        let derives = collect_derives(&ie.attrs);
        let ename = escape_ident(&ie.ident.to_string());
        let has_lt = has_lifetime_params(&ie.generics)
            || ie.variants.iter().any(|v| fields_have_borrowed(&v.fields));
        let has_bad_derive = ie
            .variants
            .iter()
            .any(|v| fields_block_slime_derive(&v.fields, &ie.ident.to_string()));

        let mut slime_derives = Vec::new();
        let mut emit_copy = false;
        for d in &derives {
            match d.as_str() {
                "Copy" if !has_lt => emit_copy = true,
                "Clone" | "PartialEq" => {
                    if has_bad_derive || has_lt {
                        self.flag("M_DERIVE_UNSUPPORTED", line, format!("`@derive({d})` deferred on `{ename}` due to Box/Map/Set/view/recursive field"));
                        self.write_indent();
                        self.out.push_str(&format!("// deferred derive({d}): unsupported or recursive field shape\n"));
                    } else {
                        slime_derives.push(d.as_str());
                    }
                }
                "Debug" | "Eq" | "Ord" | "PartialOrd" | "Hash" | "Default" => {
                    self.write_indent();
                    self.out.push_str(&format!("// derive({d}) omitted\n"));
                }
                other => {
                    self.flag("M_DERIVE_CUSTOM", line, format!("custom derive `{other}` requires `@derive_fn` or manual impl"));
                    self.write_indent();
                    self.out.push_str(&format!("// custom derive({other})\n"));
                }
            }
        }
        if emit_copy {
            self.write_indent();
            self.out.push_str("@copy\n");
        }
        if !slime_derives.is_empty() {
            self.write_indent();
            self.out.push_str(&format!("@derive({})\n", slime_derives.join(", ")));
        }

        self.emit_non_test_cfg(&ie.attrs, line);
        if has_lt {
            self.flag("M_VIEW_ENUM", line, format!("enum `{ename}` carries borrowed views; Slime has no `view enum` syntax yet"));
            self.write_indent();
            self.out.push_str("// view enum: borrowed fields require manual arena/owned conversion in Slime\n");
        }
        self.write_indent();
        self.emit_vis(&ie.vis);
        let gens = translate_generic_params(&ie.generics, Some(&ename));
        let wc = translate_where_clause(ie.generics.where_clause.as_ref(), Some(&ename));
        self.out.push_str(&format!("enum {ename}{gens}{wc} {{\n"));
        self.indent += 1;
        for v in &ie.variants {
            let vline = v.ident.span().start().line;
            self.flush_comments_before(first_token_line(v, vline), false);
            self.emit_doc_attrs(&v.attrs);
            self.write_indent();
            let vname = escape_ident(&v.ident.to_string());
            match &v.fields {
                Fields::Unit => {
                    self.out.push_str(&vname);
                    if let Some((_, disc)) = &v.discriminant {
                        self.out.push_str(" = ");
                        let d = self.render_expr(disc);
                        self.out.push_str(&d);
                    }
                    self.out.push_str(",\n");
                }
                Fields::Unnamed(u) => {
                    let tys: Vec<String> = u
                        .unnamed
                        .iter()
                        .map(|f| translate_type(&f.ty, Some(&ename)).text)
                        .collect();
                    self.out.push_str(&format!("{vname}({}),\n", tys.join(", ")));
                }
                Fields::Named(n) => {
                    let has_field_docs = n.named.iter().any(|f| {
                        f.attrs.iter().any(|a| a.path().is_ident("doc"))
                    });
                    if has_field_docs {
                        self.out.push_str(&format!("{vname} {{\n"));
                        self.indent += 1;
                        for f in &n.named {
                            let fline = f.colon_token.as_ref().map_or(vline, |t| t.span.start().line);
                            self.flush_comments_before(first_token_line(f, fline), false);
                            self.emit_doc_attrs(&f.attrs);
                            let fnm = f
                                .ident
                                .as_ref()
                                .map(|i| escape_ident(&i.to_string()))
                                .unwrap_or_default();
                            let fty = translate_type(&f.ty, Some(&ename)).text;
                            self.write_indent();
                            self.out.push_str(&format!("{fnm}: {fty},\n"));
                        }
                        self.indent = self.indent.saturating_sub(1);
                        self.write_indent();
                        self.out.push_str("},\n");
                    } else {
                        let fields: Vec<String> = n
                            .named
                            .iter()
                            .map(|f| {
                                let fnm = f
                                    .ident
                                    .as_ref()
                                    .map(|i| escape_ident(&i.to_string()))
                                    .unwrap_or_default();
                                let fty = translate_type(&f.ty, Some(&ename)).text;
                                format!("{fnm}: {fty}")
                            })
                            .collect();
                        self.out.push_str(&format!("{vname} {{ {} }},\n", fields.join(", ")));
                    }
                }
            }
        }
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn emit_trait(&mut self, tr: &ItemTrait) {
        let line = tr.trait_token.span.start().line;
        self.emit_doc_attrs(&tr.attrs);
        self.emit_non_test_cfg(&tr.attrs, line);
        if tr.unsafety.is_some() {
            let ob = obligation_for_unsafe_trait(tr, &mut self.obligation_counter);
            self.emit_obligations(vec![ob]);
            self.flag("M_UNSAFE", line, "unsafe trait converted to trusted obligation");
        }
        self.write_indent();
        self.emit_vis(&tr.vis);
        let tname = escape_ident(&tr.ident.to_string());
        let gens = translate_generic_params(&tr.generics, None);
        let supers = format_trait_bounds(&tr.supertraits, None);
        let sup_clause = if supers.is_empty() {
            String::new()
        } else {
            format!(": {supers}")
        };
        let wc = translate_where_clause(tr.generics.where_clause.as_ref(), None);
        self.out.push_str(&format!("trait {tname}{gens}{sup_clause}{wc} {{\n"));
        self.indent += 1;
        let prev_in_trait = self.in_trait;
        self.in_trait = true;
        for ti in &tr.items {
            match ti {
                TraitItem::Fn(tf) => {
                    self.emit_doc_attrs(&tf.attrs);
                    let qname = format!("{tname}.{}", tf.sig.ident);
                    let fline = tf.sig.fn_token.span.start().line;
                    if let Some(body) = &tf.default {
                        self.begin_fn(qname.clone());
                        if tf.sig.unsafety.is_some() {
                            let ob = obligation_for_unsafe_fn(&tf.sig, &qname, &mut self.obligation_counter);
                            self.emit_obligations(vec![ob]);
                            self.flag("M_UNSAFE", fline, "unsafe trait method converted to trusted obligation");
                        }
                        self.write_indent();
                        self.emit_fn_sig(&tf.sig, false);
                        self.out.push(' ');
                        self.emit_block(body);
                        self.out.push('\n');
                        self.end_fn(qname, fline, false);
                    } else {
                        self.write_indent();
                        self.emit_fn_sig(&tf.sig, false);
                        self.out.push('\n');
                    }
                }
                TraitItem::Type(tt) => {
                    self.write_indent();
                    let name = escape_ident(&tt.ident.to_string());
                    self.out.push_str(&format!("type {name}\n"));
                }
                TraitItem::Const(tc) => {
                    self.write_indent();
                    let name = escape_ident(&tc.ident.to_string());
                    let ty = translate_type(&tc.ty, None).text;
                    self.out.push_str(&format!("const {name}: {ty}\n"));
                }
                other => {
                    let tline = other.to_token_stream().into_iter().next().map_or(0, |t| t.span().start().line);
                    self.flag("M_UNSUPPORTED_ITEM", tline, "untranslated trait item");
                }
            }
        }
        self.in_trait = prev_in_trait;
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push_str("}\n");
    }

    fn emit_impl(&mut self, imp: &ItemImpl) {
        let inherent = from_str::inherent(imp, &self.text_parsers)
            .or_else(|| self.owned_iter.inherent(imp));
        let imp = inherent.as_ref().unwrap_or(imp);
        let line = imp.impl_token.span.start().line;
        self.emit_doc_attrs(&imp.attrs);
        self.emit_non_test_cfg(&imp.attrs, line);
        if imp.unsafety.is_some() {
            let ob = obligation_for_unsafe_impl(imp, &mut self.obligation_counter);
            self.emit_obligations(vec![ob]);
            self.flag("M_UNSAFE", line, "unsafe impl converted to trusted obligation");
        }
        let target = translate_type(&imp.self_ty, None);
        if let Some((code, msg)) = target.note {
            self.flag(code, line, msg);
        }
        let gens = translate_generic_params(&imp.generics, Some(&target.text));
        let wc = translate_where_clause(imp.generics.where_clause.as_ref(), Some(&target.text));
        // Match the inherent constructor emitted by #[derive(Default)].
        let default_impl = imp.trait_.as_ref().is_some_and(|(_, path, _)| {
            self.index.is_std_default(path.segments.iter())
                && matches!(imp.items.as_slice(), [ImplItem::Fn(f)] if f.sig.ident == "default" && f.sig.inputs.is_empty())
        });
        let is_display = display::is_display(imp, &self.display_paths);
        let adapter = match imp.items.as_slice() {
            [ImplItem::Fn(m)] if is_display
                && !self.index.method_rets.contains_key(&(crate::types::strip_generic_args(&target.text).to_owned(), "to_string".into())) =>
            {
                display::adapter(m)
            }
            _ => None,
        };
        let trait_prefix = match &imp.trait_ {
            Some(_) if default_impl || adapter.is_some() => String::new(),
            Some(_) if self.hasher.matches(imp) => "RustHasher for ".to_owned(),
            Some((_, path, _)) => {
                let tp = crate::types::translate_type_path(path, Some(&target.text));
                if let Some((code, msg)) = tp.note {
                    self.flag(code, line, msg);
                }
                format!("{} for ", tp.text)
            }
            None => String::new(),
        };
        let prev_in_trait_impl = self.in_trait_impl;
        self.in_trait_impl = imp.trait_.is_some();
        let prev_self = self.self_ty_name.replace(target.text.clone());
        self.write_indent();
        self.out.push_str(&format!("impl{gens} {trait_prefix}{}{wc} {{\n", target.text));
        self.indent += 1;
        let total_items = imp.items.len();
        for (idx, ii) in imp.items.iter().enumerate() {
            match ii {
                ImplItem::Fn(mf) => {
                    let fline = mf.sig.fn_token.span.start().line;
                    self.flush_comments_before(first_token_line(mf, fline), false);
                    let qname = format!("{}.{}", target.text, mf.sig.ident);
                    let public = Visibility::Public(Default::default());
                    let vis = if default_impl || adapter.is_some() { &public } else { &mf.vis };
                    self.emit_method(adapter.as_ref().unwrap_or(mf), &qname, vis, is_display && adapter.is_none());
                    if idx + 1 < total_items {
                        self.out.push('\n');
                    }
                }
                ImplItem::Const(mc) => {
                    let cline = mc.const_token.span.start().line;
                    self.emit_doc_attrs(&mc.attrs);
                    self.emit_non_test_cfg(&mc.attrs, cline);
                    let name = escape_ident(&mc.ident.to_string());
                    let ty = translate_type(&mc.ty, Some(&target.text)).text;
                    let val = self.render_expr(&mc.expr);
                    self.flush_pending_obligations();
                    self.write_indent();
                    self.emit_vis(&mc.vis);
                    self.out.push_str(&format!("const {name}: {ty} = {val}\n"));
                }
                ImplItem::Type(mt) => {
                    self.write_indent();
                    let name = escape_ident(&mt.ident.to_string());
                    let ty = translate_type(&mt.ty, Some(&target.text)).text;
                    self.out.push_str(&format!("type {name} = {ty}\n"));
                }
                ImplItem::Macro(mm) => {
                    let mline = mm.mac.bang_token.span.start().line;
                    self.flag("M_MACRO_UNEXPANDED", mline, format!("unexpanded impl macro `{}!`", mm.mac.path.to_token_stream()));
                    self.write_indent();
                    self.out.push_str(&format!("// unexpanded impl macro: {}!({})\n", mm.mac.path.to_token_stream(), mm.mac.tokens));
                }
                _ => {}
            }
        }
        self.indent = self.indent.saturating_sub(1);
        self.write_indent();
        self.out.push_str("}\n");
        self.self_ty_name = prev_self;
        self.in_trait_impl = prev_in_trait_impl;
    }

    fn emit_method(&mut self, mf: &syn::ImplItemFn, qname: &str, vis: &Visibility, unresolved_display: bool) {
        let line = mf.sig.fn_token.span.start().line;
        let is_test = has_test_attr(&mf.attrs) || self.in_test_context;
        self.emit_doc_attrs(&mf.attrs);
        self.begin_fn(qname.to_owned());
        self.push_type_scope();
        self.emit_non_test_cfg(&mf.attrs, line);
        if unresolved_display {
            self.flag("M_DISPLAY", line, "formatter state or conflicting to_string method requires manual conversion");
        }
        let prev_unsafe = self.in_unsafe;
        if mf.sig.unsafety.is_some() {
            let ob = obligation_for_unsafe_fn(&mf.sig, qname, &mut self.obligation_counter);
            self.emit_obligations(vec![ob]);
            self.flag("M_UNSAFE", line, "unsafe method converted to trusted obligation");
            self.in_unsafe = true;
        }
        if mf.sig.asyncness.is_some() {
            self.flag("M_ASYNC", line, "async method requires Slime task/channel rewrite");
        }
        self.write_indent();
        self.emit_vis(vis);
        let specialized = self.text_bound.specialize(&mf.sig);
        let prelude = self.emit_fn_sig(specialized.as_ref().unwrap_or(&mf.sig), true);
        self.out.push(' ');
        self.emit_block_with_prelude(&mf.block, &prelude);
        self.out.push('\n');
        self.in_unsafe = prev_unsafe;
        self.pop_type_scope();
        self.end_fn(qname.to_owned(), line, is_test);
    }

    fn emit_fn(&mut self, func: &ItemFn, qprefix: Option<&str>, in_block: bool) {
        let line = func.sig.fn_token.span.start().line;
        let raw_name = func.sig.ident.to_string();
        let qname = match qprefix {
            Some(p) => format!("{p}.{raw_name}"),
            None => raw_name.clone(),
        };
        let is_test = has_test_attr(&func.attrs);
        let should_panic = has_attr_name(&func.attrs, "should_panic");
        self.emit_doc_attrs(&func.attrs);
        self.begin_fn(qname.clone());
        self.push_type_scope();

        let prev_unsafe = self.in_unsafe;
        self.emit_non_test_cfg(&func.attrs, line);
        if func.sig.unsafety.is_some() {
            let ob = obligation_for_unsafe_fn(&func.sig, &qname, &mut self.obligation_counter);
            self.emit_obligations(vec![ob]);
            self.flag("M_UNSAFE", line, "unsafe fn converted to trusted obligation");
            self.in_unsafe = true;
        }
        if func.sig.asyncness.is_some() {
            self.flag("M_ASYNC", line, "async fn requires Slime task/channel rewrite");
        }

        if is_test {
            if !matches!(func.sig.output, ReturnType::Default) {
                self.flag("M_TEST_RESULT", line, "Rust test returns `Result`; assert `Ok(_)` explicitly in Slime test");
                self.write_indent();
                self.out.push_str("// Rust test returned Result; assert Ok(_) explicitly\n");
            }
            if should_panic {
                self.flag("M_SHOULD_PANIC", line, "`#[should_panic]` test needs manual trap expectation");
                self.write_indent();
                self.out.push_str("// #[should_panic]: verify expected trap in Slime test harness\n");
            }
            self.write_indent();
            self.out.push_str(&format!("test \"{raw_name}\" "));
            self.emit_block(&func.block);
            self.out.push('\n');
            self.in_unsafe = prev_unsafe;
            self.pop_type_scope();
            self.end_fn(qname, line, true);
            return;
        }

        self.write_indent();
        if !in_block {
            let fn_name = escape_ident(&func.sig.ident.to_string());
            self.emit_vis_named(&func.vis, &fn_name);
        }
        let specialized = self.text_bound.specialize(&func.sig);
        let prelude = self.emit_fn_sig(specialized.as_ref().unwrap_or(&func.sig), true);
        self.out.push(' ');
        self.emit_block_with_prelude(&func.block, &prelude);
        self.out.push('\n');
        self.in_unsafe = prev_unsafe;
        self.pop_type_scope();
        self.end_fn(qname, line, self.in_test_context);
    }

    fn emit_fn_sig(&mut self, sig: &Signature, include_from: bool) -> Vec<String> {
        let hasher = self.hasher.specialize(sig);
        let sig = hasher.as_ref().unwrap_or(sig);
        let line = sig.fn_token.span.start().line;
        let fname = escape_ident(&sig.ident.to_string());
        let self_ty_owned = self.self_ty_name.clone();
        let self_ty = self_ty_owned.as_deref();
        let gens = translate_generic_params(&sig.generics, self_ty);
        if sig.variadic.is_some() {
            self.flag("M_VARIADIC", line, "C variadic parameters are not supported directly");
        }
        let mut params = Vec::new();
        let mut prelude = Vec::new();
        let mut synth_idx = 0usize;
        for arg in &sig.inputs {
            match arg {
                FnArg::Receiver(r) => {
                    if let Some(st) = self_ty {
                        let depth = if r.reference.is_some() && !self.in_unsafe { 1 } else { 0 };
                        self.bind_reference("self", st, depth, r.reference.is_some() && r.mutability.is_some());
                    }
                    if r.reference.is_some() && r.mutability.is_some() {
                        params.push("mut self".to_owned());
                    } else if r.reference.is_some() {
                        params.push("self".to_owned());
                    } else {
                        params.push("take self".to_owned());
                    }
                }
                FnArg::Typed(pt) => {
                    let is_local_mut = matches!(pt.pat.as_ref(), Pat::Ident(pi) if pi.mutability.is_some());
                    let impl_fn = self.translate_impl_fn_param(&pt.ty, self_ty);
                    let (override_mode, mapped) = match impl_fn {
                        Some((mode, m)) => (Some(mode), m),
                        None => (None, translate_type(&pt.ty, self_ty)),
                    };
                    if let Some((code, msg)) = mapped.note {
                        self.flag(code, line, msg);
                    }
                    let pname = match pt.pat.as_ref() {
                        Pat::Ident(pi) if pi.ident != "_" => {
                            let nm = escape_ident(&pi.ident.to_string());
                            let depth = if self.in_unsafe || override_mode.is_some() {
                                0
                            } else {
                                crate::emit_expr::safe_ref_depth_of_type(&pt.ty)
                            };
                            let mutable = override_mode.is_none()
                                && matches!(pt.ty.as_ref(), syn::Type::Reference(r) if r.mutability.is_some());
                            self.bind_reference(nm.clone(), mapped.text.clone(), depth, mutable);
                            nm
                        }
                        Pat::Wild(_) | Pat::Ident(_) => {
                            synth_idx += 1;
                            format!("_unused_{synth_idx}")
                        }
                        other => {
                            synth_idx += 1;
                            let tmp = format!("_arg_{synth_idx}");
                            let pat_s = self.render_pat(other);
                            prelude.push(format!("let {pat_s} = {tmp}"));
                            tmp
                        }
                    };
                    let mode_prefix = if let Some(m) = override_mode {
                        m
                    } else {
                        match pt.ty.as_ref() {
                            syn::Type::Reference(tr) if tr.mutability.is_some() => "mut ",
                            syn::Type::Reference(_) => "",
                            other if !is_known_copy_type(other) && !is_borrowed_type(other) => "take ",
                            _ => "",
                        }
                    };
                    // In Rust, `mut x: T` (by value) mutates a local copy, not the caller's binding.
                    if is_local_mut && mode_prefix != "mut " && !pname.starts_with("_unused_") {
                        prelude.push(format!("let mut {pname} = {pname}"));
                    }
                    params.push(format!("{mode_prefix}{pname}: {}", mapped.text));
                }
            }
        }
        let mut ret_str = String::new();
        if let ReturnType::Type(_, rty) = &sig.output {
            let mapped = translate_type(rty, self_ty);
            if let Some((code, msg)) = mapped.note {
                self.flag(code, line, msg);
            }
            if mapped.text != "()" {
                ret_str.push_str(&format!(" -> {}", mapped.text));
                if include_from {
                    let borrow = analyze_fn_borrows(sig);
                    if !borrow.from_sources.is_empty() {
                        ret_str.push_str(&format!(" from {}", borrow.from_sources.join(", ")));
                    }
                    if borrow.has_complex_lifetime {
                        self.flag("M_COMPLEX_LIFETIME", line, "multiple named lifetimes mapped to `from`; verify loan sources");
                    }
                }
            }
        }
        let wc = translate_where_clause(sig.generics.where_clause.as_ref(), self_ty);
        self.out
            .push_str(&format!("fn {fname}{gens}({}){ret_str}{wc}", params.join(", ")));
        prelude
    }

    fn translate_impl_fn_param(
        &self,
        ty: &syn::Type,
        self_ty: Option<&str>,
    ) -> Option<(&'static str, crate::types::MappedType)> {
        let mut inner = ty;
        loop {
            match inner {
                syn::Type::Paren(p) => inner = &p.elem,
                syn::Type::Group(g) => inner = &g.elem,
                _ => break,
            }
        }
        let (is_ref, is_mut_ref, it) = match inner {
            syn::Type::Reference(tr) => {
                let mut target = tr.elem.as_ref();
                loop {
                    match target {
                        syn::Type::Paren(p) => target = &p.elem,
                        syn::Type::Group(g) => target = &g.elem,
                        _ => break,
                    }
                }
                let syn::Type::ImplTrait(it) = target else {
                    return None;
                };
                (true, tr.mutability.is_some(), it)
            }
            syn::Type::ImplTrait(it) => (false, false, it),
            _ => return None,
        };
        if it.bounds.len() != 1 {
            return None;
        }
        let syn::TypeParamBound::Trait(tb) = it.bounds.first()? else {
            return None;
        };
        if tb.lifetimes.is_some() || !matches!(tb.modifier, syn::TraitBoundModifier::None) {
            return None;
        }
        let path_str = tb
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::");
        let kind = match path_str.as_str() {
            "Fn" | "std::ops::Fn" | "core::ops::Fn" => "Fn",
            "FnMut" | "std::ops::FnMut" | "core::ops::FnMut" => "FnMut",
            "FnOnce" | "std::ops::FnOnce" | "core::ops::FnOnce" => "FnOnce",
            _ => return None,
        };
        let is_bare = tb.path.segments.len() == 1;
        let root_seg = tb.path.segments.first().map(|s| s.ident.to_string());
        if (is_bare
            && (self.shadowed_fn_traits.contains(kind)
                || self.shadowed_fn_traits.contains("*")))
            || (!is_bare
                && root_seg
                    .as_deref()
                    .is_some_and(|r| self.shadowed_fn_traits.contains(r)))
        {
            return None;
        }
        let mode = match (kind, is_ref, is_mut_ref) {
            ("Fn", false, false) | ("Fn", true, false) | ("FnOnce", false, false) => "take ",
            ("FnMut", true, true) => "mut ",
            _ => return None,
        };
        let last = tb.path.segments.last()?;
        let syn::PathArguments::Parenthesized(pargs) = &last.arguments else {
            return None;
        };
        let mut note = None;
        let mut inputs = Vec::with_capacity(pargs.inputs.len());
        for arg_ty in &pargs.inputs {
            let mapped = translate_type(arg_ty, self_ty);
            if note.is_none() {
                note = mapped.note;
            }
            inputs.push(mapped.text);
        }
        let ret = match &pargs.output {
            ReturnType::Default => String::new(),
            ReturnType::Type(_, rty) => {
                let mapped = translate_type(rty, self_ty);
                if note.is_none() {
                    note = mapped.note;
                }
                format!(" -> {}", mapped.text)
            }
        };
        Some((
            mode,
            crate::types::MappedType {
                text: format!("{kind}({}){ret}", inputs.join(", ")),
                note,
            },
        ))
    }

    fn emit_vis(&mut self, vis: &Visibility) {
        let promote = self.only_items.is_some() && !self.in_trait && !self.in_trait_impl;
        if promote || crate::emit_item_is_exported_vis(vis) {
            self.out.push_str("pub ");
        }
    }

    fn emit_vis_named(&mut self, vis: &Visibility, name: &str) {
        let child_promote = self.indent == 0
            && !self.is_root_file
            && !self.in_trait
            && !self.in_trait_impl
            && matches!(vis, Visibility::Inherited)
            && self.promote_for_child.contains(name);
        if child_promote {
            self.out.push_str("pub ");
        } else {
            self.emit_vis(vis);
        }
    }

    fn emit_non_test_cfg(&mut self, attrs: &[Attribute], line: usize) {
        if let Some(cfg_txt) = non_test_cfg_attr(attrs) {
            self.flag("M_CFG_ATTR", line, format!("conditional `{cfg_txt}` requires manual target selection"));
            self.write_indent();
            self.out.push_str(&format!("// {cfg_txt}\n"));
        }
    }

    fn flush_pending_obligations(&mut self) {
        let prefix = self.drain_pending_obligations();
        if !prefix.is_empty() {
            self.out.push_str(&prefix);
        }
    }

    fn emit_doc_attrs(&mut self, attrs: &[Attribute]) {
        for attr in attrs {
            if attr.path().is_ident("doc") {
                if let syn::Meta::NameValue(nv) = &attr.meta {
                    if let syn::Expr::Lit(el) = &nv.value {
                        if let syn::Lit::Str(ls) = &el.lit {
                            let val = ls.value();
                            for part in val.split('\n') {
                                let part = part.strip_suffix('\r').unwrap_or(part);
                                self.write_indent();
                                self.out.push_str("///");
                                if !part.starts_with(' ') && !part.is_empty() {
                                    self.out.push(' ');
                                }
                                self.out.push_str(part);
                                self.out.push('\n');
                            }
                            let mut iter = attr.to_token_stream().into_iter();
                            let start_line = iter.next().map_or(0, |t| t.span().start().line);
                            let end_line = iter.last().map_or(start_line, |t| t.span().end().line);
                            let _ = self.comments.consume_doc_in_range(start_line, end_line);
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn is_omitted_rust_std_import(line: &str) -> bool {
    // Only keep explicit Slime std modules if present; omit Rust std/core/alloc library paths.
    matches!(line, "std" | "core" | "alloc")
        || line.starts_with("core.")
        || line.starts_with("alloc.")
        || line.starts_with("std.alloc")
        || line.starts_with("std.any")
        || line.starts_with("std.arch")
        || line.starts_with("std.backtrace")
        || line.starts_with("std.bool")
        || line.starts_with("std.borrow")
        || line.starts_with("std.boxed")
        || line.starts_with("std.cell")
        || line.starts_with("std.cfg")
        || line.starts_with("std.char")
        || line.starts_with("std.cmp")
        || line.starts_with("std.collections")
        || line.starts_with("std.convert")
        || line.starts_with("std.dbg")
        || line.starts_with("std.default")
        || line.starts_with("std.env")
        || line.starts_with("std.error")
        || line.starts_with("std.f32")
        || line.starts_with("std.f64")
        || line.starts_with("std.ffi")
        || line.starts_with("std.fmt")
        || line.starts_with("std.format")
        || line.starts_with("std.fs")
        || line.starts_with("std.future")
        || line.starts_with("std.hash")
        || line.starts_with("std.hint")
        || line.starts_with("std.i8")
        || line.starts_with("std.i16")
        || line.starts_with("std.i32")
        || line.starts_with("std.i64")
        || line.starts_with("std.i128")
        || line.starts_with("std.io")
        || line.starts_with("std.isize")
        || line.starts_with("std.iter")
        || line.starts_with("std.marker")
        || line.starts_with("std.mem")
        || line.starts_with("std.net")
        || line.starts_with("std.num")
        || line.starts_with("std.ops")
        || line.starts_with("std.option")
        || line.starts_with("std.os")
        || line.starts_with("std.panic")
        || line.starts_with("std.path")
        || line.starts_with("std.pin")
        || line.starts_with("std.prelude")
        || line.starts_with("std.process")
        || line.starts_with("std.ptr")
        || line.starts_with("std.rc")
        || line.starts_with("std.result")
        || line.starts_with("std.slice")
        || line.starts_with("std.str")
        || line.starts_with("std.string")
        || line.starts_with("std.sync")
        || line.starts_with("std.task")
        || line.starts_with("std.thread")
        || line.starts_with("std.time")
        || line.starts_with("std.u8")
        || line.starts_with("std.u16")
        || line.starts_with("std.u32")
        || line.starts_with("std.u64")
        || line.starts_with("std.u128")
        || line.starts_with("std.usize")
        || line.starts_with("std.vec")
}

pub(crate) fn flatten_use_tree_with_mods(
    tree: &UseTree,
    mut prefix: Vec<String>,
    out: &mut Vec<String>,
    is_root_file: bool,
    known_modules: &std::collections::BTreeSet<String>,
) {
    match tree {
        UseTree::Path(p) => {
            let seg = escape_path_seg(&p.ident.to_string());
            if seg != "self" {
                prefix.push(seg);
            }
            flatten_use_tree_with_mods(&p.tree, prefix, out, is_root_file, known_modules);
        }
        UseTree::Name(n) => {
            let name = escape_path_seg(&n.ident.to_string());
            if name != "self" {
                prefix.push(name);
            }
            if !prefix.is_empty() {
                out.push(prefix.join("."));
            }
        }
        UseTree::Rename(r) => {
            let src = escape_path_seg(&r.ident.to_string());
            let dst = escape_ident(&r.rename.to_string());
            if src != "self" {
                prefix.push(src);
            }
            if !prefix.is_empty() {
                out.push(format!("{} as {dst}", prefix.join(".")));
            }
        }
        UseTree::Glob(_) => {
            prefix.push("*".to_owned());
            out.push(prefix.join("."));
        }
        UseTree::Group(g) => {
            let mut simple = Vec::new();
            let mut complex = Vec::new();
            let prefix_joined = prefix.join(".");
            let is_std_root = matches!(prefix_joined.as_str(), "std" | "core" | "alloc");
            let mod_key = prefix_joined.strip_prefix("crate.").unwrap_or(&prefix_joined);
            for item in &g.items {
                if is_std_root {
                    flatten_use_tree_with_mods(item, prefix.clone(), out, is_root_file, known_modules);
                    continue;
                }
                match item {
                    UseTree::Name(n) if n.ident == "self" => {
                        if is_root_file && known_modules.contains(mod_key) {
                            out.push(prefix_joined.clone());
                        }
                    }
                    UseTree::Name(n) => {
                        simple.push(escape_path_seg(&n.ident.to_string()));
                    }
                    UseTree::Rename(r) if r.ident != "self" => {
                        let dst = r.rename.to_string();
                        if dst == "_" {
                            continue;
                        }
                        simple.push(format!("{} as {}", escape_path_seg(&r.ident.to_string()), escape_ident(&dst)));
                    }
                    other => complex.push(other),
                }
            }
            if !simple.is_empty() && !prefix.is_empty() {
                out.push(format!("{}.{{{}}}", prefix.join("."), simple.join(", ")));
            } else if !simple.is_empty() {
                out.extend(simple);
            }
            for c in complex {
                flatten_use_tree_with_mods(c, prefix.clone(), out, is_root_file, known_modules);
            }
        }
    }
}

fn collect_derives(attrs: &[Attribute]) -> Vec<String> {
    let mut out = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if let Some(last) = meta.path.segments.last() {
                out.push(last.ident.to_string());
            }
            Ok(())
        });
    }
    out
}

fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
    })
}

fn has_attr_name(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|a| a.path().is_ident(name))
}

fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && a.to_token_stream().to_string().contains("test")
    })
}

fn fields_have_borrowed(fields: &Fields) -> bool {
    fields.iter().any(|f| is_borrowed_type(&f.ty))
}

fn non_test_cfg_attr(attrs: &[Attribute]) -> Option<String> {
    for a in attrs {
        if a.path().is_ident("cfg") {
            let txt = a.meta.to_token_stream().to_string();
            if txt != "cfg (test)" && txt != "cfg(test)" {
                return Some(format!("#[{txt}]"));
            }
        }
    }
    None
}

fn strip_bounds_from_generics(generics: &syn::Generics, self_ty_name: &str) -> String {
    let mut parts = Vec::new();
    for gp in &generics.params {
        match gp {
            syn::GenericParam::Lifetime(_) => {}
            syn::GenericParam::Type(tp) => parts.push(escape_ident(&tp.ident.to_string())),
            syn::GenericParam::Const(cp) => parts.push(escape_ident(&cp.ident.to_string())),
        }
    }
    let _ = self_ty_name;
    if parts.is_empty() {
        String::new()
    } else {
        format!("<{}>", parts.join(", "))
    }
}

fn fields_block_slime_derive(fields: &Fields, owner_name: &str) -> bool {
    const BLOCKED: &[&str] = &["Box", "HashMap", "BTreeMap", "HashSet", "BTreeSet", "Rc", "Arc"];
    fields.iter().any(|f| {
        let s = f.ty.to_token_stream().to_string();
        if s.contains('*') || contains_ident_token(&s, owner_name) {
            return true;
        }
        BLOCKED.iter().any(|b| contains_ident_token(&s, b))
    })
}

fn contains_ident_token(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == needle)
}

fn default_expr_for_ty(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "bool" => "false",
        "i8" => "0i8",
        "i16" => "0i16",
        "i32" => "0i32",
        "i64" => "0i64",
        "isize" => "0isize",
        "u8" => "0u8",
        "u16" => "0u16",
        "u32" => "0u32",
        "u64" => "0u64",
        "usize" => "0usize",
        "f32" => "0.0f32",
        "f64" => "0.0f64",
        "String" => "\"\".to_string()",
        "str" => "\"\"",
        t if t.starts_with("Vec<") => "Vec.new()",
        t if t.starts_with("Option<") => "None",
        t if t.starts_with("Map<") => "Map.new()",
        t if t.starts_with("Set<") => "Set.new()",
        _ => return None,
    })
}

fn truncate_one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut o: String = flat.chars().take(max.saturating_sub(3)).collect();
        o.push_str("...");
        o
    }
}

fn first_token_line<T: ToTokens>(node: &T, fallback: usize) -> usize {
    node.to_token_stream()
        .into_iter()
        .next()
        .map_or(fallback, |t| t.span().start().line)
}

fn item_start_line(item: &Item) -> usize {
    first_token_line(item, 0)
}
