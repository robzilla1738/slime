//! Blood namespaces can span files. Resolve imports to their declaring
//! modules and reuse the original signature for call argument conversion.

use super::{
    ast::{BloodFile, Import, Item},
    emit,
};
use crate::common::safe_ident;
use crate::package::{dotted, module_path};
use crate::{PortError, PortModule, SourceComment};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) struct Module {
    pub path: PathBuf,
    pub file: BloodFile,
    pub comments: Vec<SourceComment>,
    pub capacity: usize,
    pub is_test_file: bool,
}

impl Module {
    pub(super) fn namespace(&self) -> Vec<String> {
        self.file.namespace.clone().unwrap_or_else(|| {
            self.path
                .with_extension("")
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect()
        })
    }

    fn path_name(&self) -> String {
        if self.path.components().count() == 1
            && self
                .file
                .items
                .iter()
                .any(|item| matches!(item, Item::Fn(f) if f.name == "main"))
        {
            return "crate".into();
        }
        dotted(&module_path(&self.path.with_extension("")))
    }

    pub fn emit(&self, exports: &Exports, tests: &[&Module]) -> PortModule {
        emit::emit_linked(
            &self.file,
            self.comments.clone(),
            self.capacity,
            &self.path.to_string_lossy(),
            self.is_test_file,
            exports,
            tests,
        )
    }
}

#[derive(Clone)]
pub(super) struct Binding<'a> {
    pub source: String,
    pub name: String,
    pub item: &'a Item,
}

#[derive(Default)]
pub(super) struct Exports<'a>(BTreeMap<Vec<String>, BTreeMap<String, Binding<'a>>>);

impl<'a> Exports<'a> {
    fn insert(&mut self, module: &Module, name: &str, item: &'a Item) -> Result<bool, PortError> {
        let source = format!("{}.{}", module.path_name(), safe_ident(name));
        let names = self.0.entry(module.namespace()).or_default();
        if let Some(other) = names.get(name) {
            if other.source == source && std::ptr::eq(other.item, item) {
                return Ok(false);
            }
            return Err(PortError::InvalidInput(format!(
                "ambiguous Blood export {source}"
            )));
        }
        names.insert(
            name.into(),
            Binding {
                source,
                name: name.into(),
                item,
            },
        );
        Ok(true)
    }

    pub fn build(groups: &BTreeMap<Vec<String>, Vec<&'a Module>>) -> Result<Self, PortError> {
        let mut exports = Self::default();
        let mut reexports = Vec::new();
        for files in groups.values() {
            let Some(&module) = files.first() else { continue };
            for item in files.iter().flat_map(|file| &file.file.items) {
                let name = match item {
                    Item::Fn(f) if f.is_pub => &f.name,
                    Item::Const(c) if c.is_pub => &c.name,
                    Item::Enum(e) if e.is_pub => &e.name,
                    Item::Struct(s) if s.is_pub => &s.name,
                    Item::Use {
                        targets,
                        is_pub: true,
                        ..
                    } => {
                        for target in targets {
                            reexports.push((module, target));
                        }
                        continue;
                    }
                    _ => continue,
                };
                exports.insert(module, name, item)?;
            }
        }
        // A wildcard re-export may gain more names after another pass.
        // Every successful insertion consumes one distinct namespace/name pair.
        loop {
            let mut changed = false;
            for (module, target) in &reexports {
                for binding in exports.resolve(target) {
                    changed |= exports.insert(module, &binding.name, binding.item)?;
                }
            }
            if !changed {
                break;
            }
        }
        Ok(exports)
    }

    pub fn value(&self, namespace: &[String], path: &[String]) -> Option<&Binding<'a>> {
        let (leaf, prefix) = path.split_last()?;
        let ns = if prefix.is_empty() { namespace } else { prefix };
        let binding = self.0.get(ns)?.get(leaf)?;
        matches!(binding.item, Item::Fn(_) | Item::Const(_)).then_some(binding)
    }

    pub fn resolve(&self, target: &Import) -> Vec<Binding<'a>> {
        let Some((leaf, ns)) = target.path.split_last() else {
            return vec![];
        };
        let Some(names) = self.0.get(ns) else {
            return vec![];
        };
        if leaf == "*" {
            return names.values().cloned().collect();
        }
        let Some(mut binding) = names.get(leaf).cloned() else {
            return vec![];
        };
        if let Some(alias) = &target.alias {
            binding.name.clone_from(alias);
        }
        vec![binding]
    }
}
