//! A C header's struct must have one Slime identity even when many
//! translation units include it. Keep the full C context while emitting
//! each function, then write the declarations once per physical header.

use super::{
    ast::{CUnit, Item},
    emit,
    includes::Expanded,
};
use crate::{
    common::safe_ident,
    package::{dotted, module_path},
    PortError, PortModule,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Header {
    items: BTreeMap<String, Item>,
    imports: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Headers(BTreeMap<PathBuf, Header>);

fn module(header: &Path) -> PathBuf {
    // Retain the header suffix so .h and .inc with the same stem differ.
    Path::new("c_headers").join(header)
}

fn import(header: &Path, name: &str) -> String {
    format!(
        "use {}.{}\n",
        dotted(&module_path(&module(header))),
        safe_ident(name)
    )
}

fn compatible(a: &Item, b: &Item) -> bool {
    match (a, b) {
        (
            Item::Struct {
                fields: x,
                is_union: u,
                ..
            },
            Item::Struct {
                fields: y,
                is_union: v,
                ..
            },
        ) => (x == y && u == v) || (u == v && (x.is_empty() || y.is_empty())),
        (Item::Typedef { ty: x, .. }, Item::Typedef { ty: y, .. }) => x == y,
        // C self-typedef forward declaration (`typedef struct Foo Foo;`) before `struct Foo { ... };`.
        (Item::Typedef { name, ty, .. }, Item::Struct { name: sname, is_union, .. })
        | (Item::Struct { name: sname, is_union, .. }, Item::Typedef { name, ty, .. }) => {
            name == sname
                && ty.ptr_depth == 0
                && ty.array_dims.is_empty()
                && ty.base == *sname
                && (ty.is_struct != *is_union)
        }
        _ => false,
    }
}

impl Headers {
    pub(super) fn register(
        &mut self,
        unit: &CUnit,
        input: &Expanded,
    ) -> Result<BTreeMap<usize, String>, PortError> {
        let mut locations = BTreeMap::new();
        let mut imports = BTreeMap::new();
        for (index, item) in unit.items.iter().enumerate() {
            let (name, line) = match item {
                Item::Struct { name, line, .. } | Item::Typedef { name, line, .. }
                    if !name.is_empty() =>
                {
                    (name, *line)
                }
                _ => continue,
            };
            let Some(path) = input.header(line) else {
                continue;
            };
            let header = self.0.entry(path.to_owned()).or_default();
            let stored = header
                .items
                .entry(name.clone())
                .or_insert_with(|| item.clone());
            if !compatible(stored, item) {
                return Err(PortError::InvalidInput(format!(
                    "inconsistent C declaration for {name} in {}",
                    path.display()
                )));
            }
            let upgrade = matches!(
                (&*stored, item),
                (Item::Typedef { .. }, Item::Struct { .. })
            ) || matches!(
                (&*stored, item),
                (Item::Struct { fields: x, .. }, Item::Struct { fields: y, .. })
                    if x.is_empty() && !y.is_empty()
            );
            if upgrade {
                *stored = item.clone();
            }
            let mut depend = |base: &String| {
                if let Some(&other) = locations.get(base) {
                    if other != path {
                        header.imports.insert(import(other, base));
                    }
                }
            };
            match item {
                Item::Struct { fields, .. } => {
                    for (_, ty) in fields {
                        depend(&ty.base);
                    }
                }
                Item::Typedef { ty, .. } => depend(&ty.base),
                _ => {}
            }
            locations.insert(name.clone(), path);
            imports.insert(index, import(path, name));
        }
        Ok(imports)
    }

    pub(crate) fn emit(self) -> impl Iterator<Item = (PathBuf, PortModule)> {
        self.0.into_iter().map(|(path, header)| {
            let source = CUnit {
                items: header.items.into_values().collect(),
                defines: Vec::new(),
            };
            let mut out = emit::emit_unit(&source, Vec::new(), 0, &path.to_string_lossy(), false);
            out.slime_source
                .insert_str(0, &header.imports.into_iter().collect::<String>());
            let mut rel = module(&path).into_os_string();
            rel.push(".c");
            (PathBuf::from(rel), out)
        })
    }
}
