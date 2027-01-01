//! Forward public root imports straight to their definition when the
//! intermediate module is private and nobody uses its intermediate name.
use super::{
    collect_use_leaves, keywords::escape_ident, module_dot_path_for_rel, SiblingCycleResult,
};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, Visibility};

type Files = [(String, String, Option<syn::File>, usize)];

fn imports(item: &Item) -> Option<Vec<String>> {
    let Item::Use(import) = item else { return None };
    if !matches!(import.vis, Visibility::Public(_))
        || !import.attrs.is_empty()
        || import.leading_colon.is_some()
    {
        return None;
    }
    let mut names = Vec::new();
    collect_use_leaves(&import.tree, Vec::new(), &mut names);
    Some(names)
}

// Look inside macros too. A reference we cannot classify keeps the
// original forwarding declaration. String literals and comments are inert.
fn mentions(tokens: proc_macro2::TokenStream, names: &BTreeSet<String>) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Ident(id) => names.contains(&escape_ident(&id.to_string())),
        proc_macro2::TokenTree::Group(group) => mentions(group.stream(), names),
        _ => false,
    })
}

fn paths(lines: &[String]) -> Option<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for line in lines {
        // Keep aliases on the public root use. Renaming an intermediate
        // requires composing two aliases, which this pass does not do.
        let (module, name) = line.strip_prefix("crate.")?.split_once('.')?;
        if name.contains(['.', ' '])
            || name == "*"
            || result.insert(name.to_owned(), line.clone()).is_some()
        {
            return None;
        }
        if module.is_empty() {
            return None;
        }
    }
    Some(result)
}

pub(super) fn plan(files: &Files, result: &mut SiblingCycleResult) {
    let Some((root_rel, _, Some(root), _)) = files.iter().find(|f| f.0 == "src/lib.rs") else {
        return;
    };
    let mut private = BTreeSet::new();
    let mut exported = BTreeSet::new();
    for item in &root.items {
        if let Item::Mod(m) = item {
            if matches!(m.vis, Visibility::Inherited) && m.content.is_none() && m.attrs.is_empty() {
                private.insert(escape_ident(&m.ident.to_string()));
            }
        }
        if let Some(lines) = imports(item) {
            for line in lines {
                let path = line.split_whitespace().next().unwrap_or_default();
                exported.insert(path.strip_prefix("crate.").unwrap_or(path).to_owned());
            }
        }
    }
    for (rel, _, parsed, _) in files {
        let module = module_dot_path_for_rel(rel);
        if !private.contains(&module) {
            continue;
        }
        let Some(file) = parsed else { continue };
        for (i, item) in file.items.iter().enumerate() {
            let Some(forwards) = imports(item).and_then(|lines| paths(&lines)) else {
                continue;
            };
            if forwards.is_empty()
                || exported.contains(&format!("{module}.*"))
                || exported.contains(&module)
                || !forwards
                    .keys()
                    .all(|name| exported.contains(&format!("{module}.{name}")))
            {
                continue;
            }
            let names: BTreeSet<_> = forwards.keys().cloned().collect();
            let targets: BTreeSet<_> = forwards
                .values()
                .filter_map(|p| p.split('.').nth(1))
                .collect();
            if targets.contains(module.as_str())
                || targets.iter().any(|target| {
                    !files
                        .iter()
                        .any(|f| module_dot_path_for_rel(&f.0) == *target && f.2.is_some())
                })
            {
                continue;
            }
            let intermediate = BTreeSet::from([module.clone()]);
            let referenced = files.iter().any(|(other, _, ast, _)| {
                // External integration clients only see the public root.
                if other.starts_with("tests/") {
                    return false;
                }
                let Some(ast) = ast else { return true };
                let origin = module_dot_path_for_rel(other);
                ast.items.iter().enumerate().any(|(index, node)| {
                    if rel == other && index == i {
                        return false;
                    }
                    if root_rel == other && imports(node).is_some() {
                        return false;
                    }
                    // The original definition is expected to have this name.
                    // Still reject intermediate imports inside the origin.
                    if targets.contains(origin.as_str()) {
                        return mentions(node.to_token_stream(), &intermediate);
                    }
                    mentions(node.to_token_stream(), &names)
                })
            });
            if referenced {
                continue;
            }
            result
                .extra_skip_items
                .entry(rel.clone())
                .or_default()
                .insert(i);
            let root_map = result.rewrites_by_rel.entry(root_rel.clone()).or_default();
            for (name, path) in forwards {
                root_map.insert(
                    format!("{module}.{name}"),
                    path.trim_start_matches("crate.").to_owned(),
                );
            }
        }
    }
}
