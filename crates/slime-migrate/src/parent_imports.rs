//! Rust descendants can name a parent's private imports through super.
//! Slime only exports public names, so import from the source directly.
use super::{
    collect_use_leaves, item_decl_raw_name, item_is_public, keywords::escape_ident,
    module_dot_path_for_rel, SiblingCycleResult,
};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, Visibility};

fn leaves(items: &[Item], public: bool) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        if let Item::Use(u) = item {
            if u.attrs.is_empty()
                && u.leading_colon.is_none()
                && (matches!(u.vis, Visibility::Public(_)) == public)
            {
                collect_use_leaves(&u.tree, Vec::new(), &mut out);
            }
        }
    }
    out
}

fn binding(line: &str) -> (&str, &str) {
    line.split_once(" as ")
        .unwrap_or_else(|| (line, line.rsplit('.').next().unwrap_or(line)))
}

fn module_for(path: &str, local: &str, files: &BTreeSet<&str>) -> Option<String> {
    if let Some(rest) = path.strip_prefix("crate.") {
        return Some(rest.to_owned());
    }
    if let Some(rest) = path.strip_prefix("self.") {
        return Some(qualify(local, rest));
    }
    let mut parent = local;
    let mut tail = path;
    while let Some(rest) = tail.strip_prefix("super.") {
        if parent.is_empty() {
            return None;
        }
        parent = parent.rsplit_once('.').map_or("", |(p, _)| p);
        tail = rest;
    }
    if tail != path {
        return Some(qualify(parent, tail));
    }
    let sibling = qualify(local, path);
    if files.contains(sibling.as_str()) {
        return Some(sibling);
    }
    files.contains(path).then(|| path.to_owned())
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

pub(super) fn plan(
    files: &[(String, String, Option<syn::File>, usize)],
    result: &mut SiblingCycleResult,
) {
    let modules: BTreeMap<_, _> = files
        .iter()
        .filter(|(rel, _, _, _)| rel.starts_with("src/"))
        .filter_map(|(rel, _, file, _)| {
            Some((module_dot_path_for_rel(rel), (rel, &file.as_ref()?.items)))
        })
        .collect();
    let known = modules.keys().map(String::as_str).collect();
    let mut exports: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut forwards = Vec::new();
    for (module, (_, items)) in &modules {
        let surface = exports.entry(module.clone()).or_default();
        for item in items.iter().filter(|item| item_is_public(item)) {
            if let Some(name) = item_decl_raw_name(item) {
                surface.insert(escape_ident(&name));
            }
        }
        for import in leaves(items, true) {
            let (path, name) = binding(&import);
            if let Some(base) = path.strip_suffix(".*") {
                if let Some(other) = module_for(base, module, &known) {
                    forwards.push((module.clone(), other));
                }
            } else {
                surface.insert(name.to_owned());
            }
        }
    }
    // Compute public glob surfaces to a fixed point, including cycles.
    loop {
        let mut changed = false;
        for (module, other) in &forwards {
            let Some(names) = exports.get(other).cloned() else {
                continue;
            };
            let surface = exports.entry(module.clone()).or_default();
            let old = surface.len();
            surface.extend(names);
            changed |= old != surface.len();
        }
        if !changed {
            break;
        }
    }
    for (module, (rel, items)) in &modules {
        // Explicit Rust bindings take precedence over glob imports. Slime
        // treats duplicate bindings as ambiguous. Only enumerate a glob
        // when all exported names can be established from the source.
        let imports = leaves(items, false);
        let explicit: BTreeSet<_> = imports
            .iter()
            .chain(&leaves(items, true))
            .map(|line| binding(line).1.to_owned())
            .filter(|name| name != "*" && name != "_")
            .chain(super::collect_file_local_names(items))
            .collect();
        for line in &imports {
            let Some(source) = line
                .strip_prefix("crate.")
                .and_then(|v| v.strip_suffix(".*"))
            else {
                continue;
            };
            let Some((_, origin)) = modules.get(source) else {
                continue;
            };
            if origin.iter().any(|item| {
                let vis = match item {
                    Item::Struct(i) => &i.vis,
                    Item::Enum(i) => &i.vis,
                    Item::Fn(i) => &i.vis,
                    Item::Type(i) => &i.vis,
                    Item::Const(i) => &i.vis,
                    Item::Trait(i) => &i.vis,
                    Item::Use(i) => return !matches!(i.vis, Visibility::Inherited),
                    Item::Impl(_) => return false,
                    // Modules, macros and other declarations can add
                    // bindings that this export table does not describe.
                    _ => return true,
                };
                matches!(vis, Visibility::Restricted(_))
            }) {
                continue;
            }
            let names = &exports[source];
            if names.is_disjoint(&explicit) {
                continue;
            }
            let keep = names.difference(&explicit).cloned().collect::<Vec<_>>();
            let target = if keep.is_empty() {
                String::new()
            } else {
                format!("crate.{source}.{{{}}}", keep.join(", "))
            };
            result
                .rewrites_by_rel
                .entry((*rel).clone())
                .or_default()
                .insert(format!("{source}.*"), target);
        }

        let Some((parent, _)) = module.rsplit_once('.') else {
            continue;
        };
        let Some((_, parent_items)) = modules.get(parent) else {
            continue;
        };
        let mut direct = BTreeMap::new();
        let mut globs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for import in leaves(parent_items, false) {
            let (path, name) = binding(&import);
            let Some((base, leaf)) = path.rsplit_once('.') else {
                continue;
            };
            let local = module_for(base, parent, &known);
            if leaf == "*" {
                if let Some(path) = local {
                    if let Some(names) = exports.get(&path) {
                        for n in names {
                            globs
                                .entry(n.clone())
                                .or_default()
                                .insert(format!("crate.{path}.{n}"));
                        }
                    }
                }
            } else {
                let source = local.map_or_else(
                    || path.to_owned(),
                    |p| format!("crate.{}", qualify(&p, leaf)),
                );
                direct.insert(name.to_owned(), source);
            }
        }
        let declarations: BTreeSet<_> = parent_items
            .iter()
            .filter_map(item_decl_raw_name)
            .map(|s| escape_ident(&s))
            .collect();
        for import in leaves(items, false).into_iter().chain(leaves(items, true)) {
            let Some(name) = binding(&import).0.strip_prefix("super.") else {
                continue;
            };
            if name.contains('.') || declarations.contains(name) {
                continue;
            }
            let Some(path) = direct.get(name).or_else(|| {
                let paths = globs.get(name)?;
                (paths.len() == 1).then(|| paths.first()).flatten()
            }) else {
                continue;
            };
            let target = if path.rsplit('.').next() == Some(name) {
                path.clone()
            } else {
                format!("{path} as {name}")
            };
            result
                .rewrites_by_rel
                .entry((*rel).clone())
                .or_default()
                .entry(qualify(parent, name))
                .or_insert(target);
        }
    }
}

/// Slime's parent glob exposes public items only. Keep the parent glob
/// for those items and carry named private imports by their source path.
#[derive(Default)]
pub(crate) struct InlineScope {
    pub(crate) private: BTreeMap<String, String>,
    has_exports: bool,
}

impl InlineScope {
    pub(crate) fn new(items: &[Item]) -> Self {
        Self::new_in_mod(items, "")
    }

    pub(crate) fn new_in_mod(items: &[Item], mod_dot: &str) -> Self {
        let mut private = BTreeMap::new();
        let mut has_exports = false;
        let declared = super::collect_file_local_names(items);
        for item in items {
            let vis = match item {
                Item::Use(u) => {
                    if u.attrs.is_empty() && matches!(u.vis, Visibility::Inherited) {
                        let mut imports = Vec::new();
                        collect_use_leaves(&u.tree, Vec::new(), &mut imports);
                        for line in imports {
                            let (path, name) = binding(&line);
                            if matches!(name, "*" | "_") || declared.contains(name) {
                                continue;
                            }
                            if path.starts_with("crate.") {
                                private.insert(name.to_owned(), line);
                            } else if let Some(mut rem) = path.strip_prefix("super.") {
                                if !mod_dot.is_empty() {
                                    let mut parent = mod_dot.rsplit_once('.').map_or("", |(p, _)| p);
                                    let mut ok = true;
                                    while let Some(next) = rem.strip_prefix("super.") {
                                        if parent.is_empty() {
                                            ok = false;
                                            break;
                                        }
                                        parent = parent.rsplit_once('.').map_or("", |(p, _)| p);
                                        rem = next;
                                    }
                                    if ok {
                                        let abs = if parent.is_empty() {
                                            format!("crate.{rem}")
                                        } else {
                                            format!("crate.{parent}.{rem}")
                                        };
                                        let resolved = if abs.rsplit('.').next() == Some(name) {
                                            abs
                                        } else {
                                            format!("{abs} as {name}")
                                        };
                                        private.insert(name.to_owned(), resolved);
                                    }
                                }
                            }
                        }
                    }
                    &u.vis
                }
                Item::Struct(i) => &i.vis,
                Item::Enum(i) => &i.vis,
                Item::Const(i) => &i.vis,
                Item::Fn(i) => &i.vis,
                Item::Type(i) => &i.vis,
                Item::Mod(i) => &i.vis,
                Item::Trait(i) => &i.vis,
                Item::Static(i) => &i.vis,
                Item::Impl(_) => continue,
                _ => {
                    has_exports = true;
                    continue;
                }
            };
            has_exports |= crate::emit_item_is_exported_vis(vis);
        }
        Self {
            private,
            has_exports,
        }
    }

    pub(crate) fn child(&self, items: &[Item]) -> (Self, Option<Vec<String>>) {
        let mut child = Self::new(items);
        if self.private.is_empty() {
            return (child, None);
        }
        let mut inherits = false;
        let mut explicit = super::collect_file_local_names(items);
        for item in items {
            if let Item::Use(u) = item {
                let mut imports = Vec::new();
                collect_use_leaves(&u.tree, Vec::new(), &mut imports);
                if imports.iter().any(|line| line == "super.*") {
                    if !u.attrs.is_empty() || !matches!(u.vis, Visibility::Inherited) {
                        return (child, None);
                    }
                    inherits = true;
                }
                explicit.extend(imports.iter().map(|line| binding(line).1.to_owned()));
            }
        }
        if !inherits {
            return (child, None);
        }
        let mut lines = Vec::new();
        if self.has_exports {
            lines.push("super.*".to_owned());
        }
        for (name, path) in &self.private {
            if !explicit.contains(name) {
                lines.push(path.clone());
                child.private.insert(name.clone(), path.clone());
            }
        }
        (child, Some(lines))
    }
}
