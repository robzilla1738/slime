//! A Rust parent can re-export several children that mutually refer to one
//! another via `use super::*`. Slime allows recursive definitions in one
//! module but forbids import cycles. Keep each public path as a facade and
//! emit the recursive component once in a private sibling.

use super::{
    item_decl_raw_name, item_is_public, keywords::escape_ident, module_dot_path_for_rel,
    SiblingCycleResult,
};
use std::collections::{BTreeMap, BTreeSet};
use syn::visit::Visit;

pub(super) struct Member {
    pub shared: String,
    pub exports: Vec<String>,
}

// Moving a conditional definition to an unconditional sibling could change
// which names are visible, even if its use sites appear unconditional.
#[derive(Default)]
struct Conditional(bool);

impl<'ast> Visit<'ast> for Conditional {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.0 |= attr.path().is_ident("cfg")
            || attr.path().is_ident("cfg_attr")
            || attr.path().is_ident("test")
            || attr.path().is_ident("path");
    }
}

fn public_leaf(file: &syn::File) -> Option<Vec<String>> {
    let mut conditional = Conditional::default();
    conditional.visit_file(file);
    if conditional.0 {
        return None;
    }
    let mut names = Vec::new();
    for item in &file.items {
        match item {
            syn::Item::Use(import)
                if matches!(import.vis, syn::Visibility::Inherited)
                    && matches!(&import.tree, syn::UseTree::Path(path)
                        if path.ident == "super" && matches!(*path.tree, syn::UseTree::Glob(_))) => {
            }
            syn::Item::Impl(_) => {}
            syn::Item::Mod(_) => return None,
            _ if item_is_public(item) => names.push(escape_ident(&item_decl_raw_name(item)?)),
            _ => return None,
        }
    }
    (!names.is_empty()).then_some(names)
}

type Graph = BTreeMap<String, BTreeSet<String>>;

fn reachable<'a>(start: &'a str, edges: &'a Graph) -> BTreeSet<&'a str> {
    let mut stack = vec![start];
    let mut seen = BTreeSet::new();
    while let Some(node) = stack.pop() {
        if seen.insert(node) {
            if let Some(next) = edges.get(node) {
                stack.extend(next.iter().map(String::as_str));
            }
        }
    }
    seen
}

pub(super) fn plan(
    files: &[(String, String, Option<syn::File>, usize)],
    imports: &mut BTreeMap<String, Vec<String>>,
    siblings: &mut SiblingCycleResult,
    modules: &mut BTreeSet<String>,
) -> BTreeMap<String, Member> {
    let mut declared = BTreeSet::new();
    let mut occupied = modules.clone();
    for (rel, _, parsed, _) in files {
        let prefix = module_dot_path_for_rel(rel);
        occupied.insert(prefix.clone());
        let Some(parent) = parsed.as_ref().filter(|_| rel.ends_with("/mod.rs")) else {
            continue;
        };
        for item in &parent.items {
            if let Some(name) = item_decl_raw_name(item) {
                occupied.insert(format!("{prefix}.{}", escape_ident(&name)));
            }
            if let syn::Item::Mod(child) = item {
                let mut conditional = Conditional::default();
                conditional.visit_item_mod(child);
                if child.content.is_none() && !conditional.0 {
                    declared.insert(format!(
                        "{prefix}.{}",
                        escape_ident(&child.ident.to_string())
                    ));
                }
            }
        }
    }
    let mut leaves = BTreeMap::new();
    for (rel, _, parsed, _) in files {
        let path = module_dot_path_for_rel(rel);
        if !declared.contains(&path)
            || !imports.contains_key(rel)
            || siblings.extra_skip_items.contains_key(rel)
        {
            continue;
        }
        if let Some(names) = parsed.as_ref().and_then(public_leaf) {
            leaves.insert(path, (rel, names));
        }
    }
    let mut forward = Graph::new();
    let mut reverse = Graph::new();
    for (path, (rel, _)) in &leaves {
        let Some((parent, _)) = path.rsplit_once('.') else {
            continue;
        };
        for line in &imports[*rel] {
            let Some(dep) = line
                .strip_prefix("crate.")
                .and_then(|s| s.strip_suffix(".*"))
            else {
                continue;
            };
            if dep.rsplit_once('.').map(|(p, _)| p) == Some(parent) && leaves.contains_key(dep) {
                forward
                    .entry(path.clone())
                    .or_default()
                    .insert(dep.to_owned());
                reverse
                    .entry(dep.to_owned())
                    .or_default()
                    .insert(path.clone());
            }
        }
    }

    let mut members = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for path in forward.keys() {
        if seen.contains(path.as_str()) {
            continue;
        }
        let from = reachable(path, &forward);
        let to = reachable(path, &reverse);
        let group: BTreeSet<_> = from.intersection(&to).copied().collect();
        seen.extend(group.iter().copied());
        if group.len() < 2 {
            continue;
        }

        let mut names = BTreeSet::new();
        if !group
            .iter()
            .flat_map(|key| &leaves[*key].1)
            .all(|name| names.insert(name))
        {
            continue;
        }
        let (parent, leaf) = path.rsplit_once('.').expect("sibling edge");
        let (dir, _) = leaves[path].0.rsplit_once('/').expect("file under src");
        let mut shared = format!("_{leaf}_recursive");
        while occupied.contains(&format!("{parent}.{shared}")) || names.contains(&shared) {
            shared.push('_');
        }
        occupied.insert(format!("{parent}.{shared}"));
        modules.insert(format!("{parent}.{shared}"));
        siblings
            .extra_sibling_mods
            .entry(format!("{dir}/mod.rs"))
            .or_default()
            .push((false, shared.clone()));
        let internal: BTreeSet<_> = group.iter().map(|key| format!("crate.{key}.*")).collect();
        for key in group {
            let (rel, exports) = &leaves[key];
            imports
                .get_mut(*rel)
                .expect("leaf imports")
                .retain(|line| !internal.contains(line));
            members.insert(
                (*rel).clone(),
                Member {
                    shared: shared.clone(),
                    exports: exports.clone(),
                },
            );
        }
    }
    members
}
