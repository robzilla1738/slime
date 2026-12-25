//! A package linker supplies one name table per source module. These tables
//! are queried after local bindings and type parameters, before builtins.

use slime_diagnostics::{FileId, Span};
use std::collections::{BTreeMap, HashMap};

type Bindings = BTreeMap<String, String>;

/// Map source-module bindings to canonical definitions in a combined AST.
#[derive(Default, Clone, Debug)]
pub struct ModuleScopes {
    files: HashMap<FileId, Vec<(Span, Bindings)>>,
}

impl ModuleScopes {
    /// Register a file or inline module. A nested module takes precedence.
    pub fn insert(&mut self, span: Span, bindings: Bindings) {
        self.files
            .entry(span.file)
            .or_default()
            .push((span, bindings));
    }

    pub(crate) fn has_file(&self, file: FileId) -> bool {
        self.files.contains_key(&file)
    }

    pub(crate) fn symbol<'a>(&'a self, span: Span, name: &'a str) -> Option<&'a str> {
        let Some(scopes) = self.files.get(&span.file) else {
            return Some(name);
        };
        let (_, names) = scopes
            .iter()
            .filter(|(scope, _)| scope.start <= span.start && scope.end >= span.end)
            .min_by_key(|(scope, _)| scope.end - scope.start)?;
        names.get(name).map(String::as_str)
    }

    pub(crate) fn qualified(&self, span: Span, segments: &[String]) -> Option<String> {
        if segments.len() < 2 || !self.files.contains_key(&span.file) {
            return None;
        }
        self.symbol(span, &segments.join(".")).map(str::to_owned)
    }
}
