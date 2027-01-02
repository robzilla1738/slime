//! A Slime glob exports items only. Rust also imports the names of public
//! submodules. Preserve those names with explicit module declarations.
use crate::{collect_use_leaves, keywords::escape_ident, module_dot_path_for_rel};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, Visibility};

#[derive(Clone, Debug, Default)]
pub(crate) struct Surface {
    pub modules: BTreeMap<String, String>,
    pub has_items: bool,
}

pub(crate) fn index(
    files: &[(String, String, Option<syn::File>, usize)],
    known: &BTreeSet<String>,
) -> BTreeMap<String, Surface> {
    let mut out = BTreeMap::new();
    for (rel, _, file, _) in files {
        if let Some(file) = file.as_ref().filter(|_| rel.starts_with("src/")) {
            collect(&mut out, &file.items, &module_dot_path_for_rel(rel), known);
        }
    }
    out
}

fn collect(
    out: &mut BTreeMap<String, Surface>,
    items: &[Item],
    path: &str,
    known: &BTreeSet<String>,
) {
    let mut surface = Surface::default();
    for item in items {
        match item {
            Item::Mod(m) => {
                let name = escape_ident(&m.ident.to_string());
                let child = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                if let Some((_, sub)) = &m.content {
                    collect(out, sub, &child, known);
                }
                if matches!(m.vis, Visibility::Public(_)) && m.attrs.is_empty() {
                    surface.modules.insert(name, child);
                }
            }
            Item::Use(u) if !matches!(u.vis, Visibility::Inherited) => {
                let mut leaves = Vec::new();
                collect_use_leaves(&u.tree, Vec::new(), &mut leaves);
                for leaf in leaves {
                    let (src, name) = leaf.split_once(" as ").unwrap_or_else(|| {
                        (leaf.as_str(), leaf.rsplit('.').next().unwrap_or_default())
                    });
                    if let Some(target) = src.strip_prefix("crate.").filter(|p| known.contains(*p))
                    {
                        if u.attrs.is_empty() && name != "_" {
                            surface.modules.insert(name.to_owned(), target.to_owned());
                        }
                    } else {
                        surface.has_items = true;
                    }
                }
            }
            _ if crate::item_is_public(item) => surface.has_items = true,
            _ => {}
        }
    }
    if !surface.modules.is_empty() {
        out.insert(path.to_owned(), surface);
    }
}
