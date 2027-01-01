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
