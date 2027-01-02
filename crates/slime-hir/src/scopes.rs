//! A package linker supplies one name table per source module. These tables
//! are queried after local bindings and type parameters, before builtins.

use slime_diagnostics::{FileId, Span};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Bindings = BTreeMap<String, String>;

/// Map source-module bindings to canonical definitions in a combined AST.
#[derive(Default, Clone, Debug)]
pub struct ModuleScopes {
    files: HashMap<FileId, Vec<(Span, Bindings)>>,
    std_files: BTreeSet<FileId>,
}

impl ModuleScopes {
    /// Register a file or inline module. A nested module takes precedence.
    pub fn insert(&mut self, span: Span, bindings: Bindings) {
        self.files
            .entry(span.file)
            .or_default()
            .push((span, bindings));
    }

    /// Record an imported stdlib binding in the innermost scope containing `span`
    /// without shadowing definitions already present in that scope.
    pub(crate) fn insert_into_enclosing(&mut self, span: Span, name: &str) {
        let Some(scopes) = self.files.get_mut(&span.file) else {
            return;
        };
        if let Some((_, names)) = scopes
            .iter_mut()
            .filter(|(scope, _)| scope.start <= span.start && scope.end >= span.end)
            .min_by_key(|(scope, _)| scope.end - scope.start)
        {
            names.entry(name.to_owned()).or_insert_with(|| name.to_owned());
        }
    }

    /// Mark a registered file as belonging to the embedded standard library.
    pub fn mark_std_file(&mut self, file: FileId) {
        self.std_files.insert(file);
    }

    pub(crate) fn is_std_file(&self, file: FileId) -> bool {
        self.std_files.contains(&file)
    }

    pub(crate) fn has_file(&self, file: FileId) -> bool {
        self.files.contains_key(&file)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Keep the lexical boundaries even when a nested module has no matching
    /// bindings. Otherwise lookup would expose an enclosing module's names.
    pub(crate) fn unqualified(&self, keep: impl Fn(&str) -> bool) -> Self {
        let mut result = Self {
            std_files: self.std_files.clone(),
            ..Self::default()
        };
        for (span, names) in self.files.values().flatten() {
            let bindings = names.iter()
                .filter(|(name, symbol)| !name.contains('.') && keep(symbol))
                .map(|(name, symbol)| (name.clone(), symbol.clone()))
                .collect();
            result.insert(*span, bindings);
        }
        result
    }

    pub(crate) fn scope_span(&self, span: Span) -> Option<Span> {
        self.files
            .get(&span.file)?
            .iter()
            .filter(|(scope, _)| scope.start <= span.start && scope.end >= span.end)
            .min_by_key(|(scope, _)| scope.end - scope.start)
            .map(|(scope, _)| *scope)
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
